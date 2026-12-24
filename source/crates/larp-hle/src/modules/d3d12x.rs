//! `d3d12_xs.dll`: virtual memory setup, device creation, root signature
//! serialization. The device and everything it creates live in
//! `larp-gpu`.

use std::ffi::c_void;

use larp_gpu::device;
use larp_gpu::object::{HRESULT, Iid, Object};

use crate::{HleExport, HleModule};

/// Device creation; first hands the device the title's general allocator
/// (`XMemAlloc`, which honours the title's hooks) for resource memory.
extern "system" fn create_device(
    adapter: *const c_void,
    parameters: *const u32,
    iid: *const Iid,
    out: *mut *const Object,
) -> HRESULT {
    larp_gpu::resource::use_allocator(super::xmem::XMemAlloc, super::xmem::XMemFree);
    larp_gpu::on_failure(host_gpu_failed);
    // Set here, before any picture is shown: the layer's own window exists
    // only once the title presents, which needs this device.
    larp_gpu::on_close(super::lifecycle::own_window_closed);
    device::create(adapter, parameters, iid, out)
}

/// A host GPU failure ends the run like a crash: reported to the crash log,
/// then the process ends as the console ends a title.
fn host_gpu_failed(what: &str) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    super::gameinput::shutdown();
    larp_loader::log_crash(&format!("larp: host GPU failure: {what}"));
    super::lifecycle::lost("The graphics card stopped answering");
    // The end below stops the thread that writes the log.
    larp_core::logging::flush();
    // One code for every failure; the real error is first in the line above.
    const DXGI_ERROR_DEVICE_REMOVED: u32 = 0x887A_0005;
    // SAFETY: ends our own process.
    unsafe { TerminateProcess(GetCurrentProcess(), DXGI_ERROR_DEVICE_REMOVED) };
    unreachable!("the process has ended")
}

/// Keeps the host's translations of the title's shaders in `dir` (a
/// folder of the cache) across runs, and its compiled pipelines in
/// `pipelines` (beside it, `<cache>/pipelines`, unless the user names
/// another folder: `LARP_PIPELINE_CACHE_DIR`).
pub fn use_shader_cache(dir: std::path::PathBuf, pipelines: std::path::PathBuf) {
    larp_gpu::pipeline::use_pipeline_cache(pipelines);
    larp_gpu::shader_cache::use_shader_cache(dir);
}

pub use larp_gpu::pipeline::{
    configure_graphics_pipeline_residency, render_phases_hooked, save_pipeline_cache, stacks_at_stall,
    wait_until_all_made,
};
/// Our own compiled shaders in place of translations, for the run's start and the offline
/// translator.
pub use larp_gpu::shader_replace;

/// Caps implicit swapchain sizing (used when no explicit resolution was requested)
/// so a high-res UI overlay plane does not inflate a default Series S swapchain to 4K.
pub fn set_default_present_cap(width: u32, height: u32) {
    larp_gpu::set_default_present_cap(width, height);
}

/// The title's watchdog heartbeat is at `at`: it is fed while the title's
/// threads wait for pipelines.
pub fn feed_watchdog_at(at: usize) {
    larp_gpu::pipeline::feed_watchdog_at(at);
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "d3d12x",
        dlls: &["d3d12_xs.dll"],
        exports: vec![
            HleExport {
                name: "D3D12ConfigureVirtualMemoryX",
                address: device::configure_virtual_memory as *const () as usize,
            },
            HleExport {
                name: "D3D12XboxCreateDevice",
                address: create_device as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeRootSignature",
                address: larp_gpu::root::serialize as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeVersionedRootSignature",
                address: larp_gpu::root::serialize_versioned as *const () as usize,
            },
            // The AMD upscaler's (Series S).
            HleExport {
                name: "D3D12CreateRootSignatureDeserializer",
                address: larp_gpu::root::create_deserializer as *const () as usize,
            },
            // A data import: the title reads the id at this address.
            HleExport {
                name: "IID_ID3D12Device",
                address: (&raw const device::IID) as usize,
            },
        ],
    }
}

/// Computes the experimental title-side HUD dimensions selected in settings.
pub use larp_gpu::hud_layout::{
    enable_live, selected_edges, selected_virtual_size, set_active_virtual_size, virtual_hud,
};

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    const CHILD: &str = "LARP_TEST_GPU_FAILURE_CHILD";

    fn child(how: &str, log: &std::path::Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "modules::d3d12x::tests::a_lost_card_ends_the_run_with_its_last_lines", "--nocapture"])
            .env(CHILD, how)
            .env("LARP_TEST_GPU_FAILURE_LOG", log)
            .env("LARP_CRASH_DUMP", "0")
            .env("NO_COLOR", "1")
            .env_remove("LARP_LOG")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null());
        command
    }

    /// Real processes (this test again) that end as a run with a lost card
    /// does, and as one whose title ends itself does.
    #[test]
    fn a_lost_card_ends_the_run_with_its_last_lines() {
        if let Ok(how) = std::env::var(CHILD) {
            larp_core::logging::init();
            larp_loader::log_crashes_to(std::env::var_os("LARP_TEST_GPU_FAILURE_LOG").unwrap().into());
            for i in 0..200 {
                tracing::warn!("line {i}");
            }
            if how == "title" {
                crate::modules::kernel::TerminateProcess(-1isize as *mut _, 9);
            }
            tracing::error!("0x887A0006: the last line");
            super::host_gpu_failed("0x887A0006: the last line");
        }
        let folder = std::env::temp_dir().join(format!("larp-gpu-failure-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("crashes.log");

        let out = child("card", &file).output().unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code().map(|c| c as u32), Some(0x887A_0005), "{log}");
        assert!(log.contains(": 0x887A0006: the last line"), "{log}");
        assert!(log.contains("larp: host GPU failure: 0x887A0006: the last line\n"), "{log}");
        let entries = std::fs::read_to_string(&file).unwrap();
        assert!(entries.contains("\nlarp: host GPU failure: 0x887A0006: the last line\n\n"), "{entries}");

        let out = child("title", &file).output().unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(9), "{log}");
        assert!(log.lines().last().is_some_and(|l| l.contains("title: terminates the process code=9")), "{log}");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
