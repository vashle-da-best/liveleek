//! Read-only startup catalog mapping, adapted from LARP PR #1945.

use std::{fs, io, ops::Deref, path::Path};

#[derive(Default)]
pub(crate) enum Catalog {
    #[default]
    Empty,
    Owned(Vec<u8>),
    #[cfg(windows)]
    Mapped(Mapping),
}

impl Catalog {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        #[cfg(windows)]
        if mmap_enabled() {
            if let Ok(value) = Mapping::map(path) {
                return Ok(value);
            }
        }
        fs::read(path).map(Self::Owned)
    }

    pub(crate) fn mapped(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Mapped(_) => true,
            _ => false,
        }
    }
}

impl Deref for Catalog {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Empty => &[],
            Self::Owned(bytes) => bytes,
            #[cfg(windows)]
            Self::Mapped(mapping) => {
                // SAFETY: the view is valid for its stored length. Its retained read
                // handle denies writes and deletion for the lifetime of this slice.
                unsafe { std::slice::from_raw_parts(mapping.view.Value.cast(), mapping.len) }
            }
        }
    }
}

#[cfg(windows)]
fn mmap_enabled() -> bool {
    !std::env::var("LARP_CATALOG_MMAP").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

#[cfg(windows)]
pub(crate) struct Mapping {
    _file: fs::File,
    view: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

// SAFETY: ownership of the read-only view and its retained file handle move
// together. The view stores an address in this process, independent of thread.
#[cfg(windows)]
unsafe impl Send for Mapping {}

#[cfg(windows)]
impl Mapping {
    fn map(path: &Path) -> io::Result<Catalog> {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY},
        };

        const FILE_SHARE_READ: u32 = 1;
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)?;
        let len = usize::try_from(file.metadata()?.len())
            .ok()
            .filter(|&len| len <= isize::MAX as usize)
            .ok_or_else(|| io::Error::other("catalog is too large to map"))?;
        if len == 0 {
            return Ok(Catalog::Empty);
        }

        // SAFETY: the live file handle permits read-only mapping.
        let handle = unsafe {
            CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the mapping handle is live and the file length is stable.
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, len) };
        let error = view.Value.is_null().then(io::Error::last_os_error);
        unsafe { CloseHandle(handle) };
        if let Some(error) = error {
            return Err(error);
        }
        Ok(Catalog::Mapped(Self {
            _file: file,
            view,
            len,
        }))
    }
}

#[cfg(windows)]
impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: this view is live and owned by this object.
        unsafe { windows_sys::Win32::System::Memory::UnmapViewOfFile(self.view) };
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn mapped_catalog_holds_writers_out_until_released() {
        let path = std::env::temp_dir().join(format!("larp-mapped-catalog-{}", std::process::id()));
        fs::write(&path, b"old").unwrap();
        let catalog = Mapping::map(&path).unwrap();
        assert!(catalog.mapped());
        assert_eq!(&*catalog, b"old");
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        drop(catalog);
        fs::write(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        fs::remove_file(&path).unwrap();
    }
}
