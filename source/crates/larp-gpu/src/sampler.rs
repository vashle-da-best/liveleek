//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

/// The switch for the console sampler's second LOD bias: `off`, `0` or
/// `false` drops it, as every build before 1.3.58 did.
const SECOND_BIAS: &str = "LARP_TITLE_MIP_BIAS";

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

impl Fields {
    fn host(&self) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        let aniso = self.mag >= 2 || self.min >= 2;
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let filter = if aniso {
            0x55
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: D3D12_TEXTURE_ADDRESS_MODE(self.address[0] as i32),
            AddressV: D3D12_TEXTURE_ADDRESS_MODE(self.address[1] as i32),
            AddressW: D3D12_TEXTURE_ADDRESS_MODE(self.address[2] as i32),
            MipLODBias: self.bias,
            MaxAnisotropy: if aniso {
                self.anisotropy.clamp(1, 16)
            } else {
                1
            },
            ComparisonFunc: D3D12_COMPARISON_FUNC(self.compare.max(1) as i32),
            BorderColor: self.border,
            MinLOD: self.min_lod,
            // Without a mip filter the console samples mip 0 only.
            MaxLOD: if self.mip == 0 {
                self.min_lod
            } else {
                self.max_lod
            },
        }
    }
}

/// The console sampler's two LOD biases as the host's one: their sum, in the
/// host's range. A bias that is not a finite number counts as none.
///
/// The title keeps the first at 0 and puts the bias of its upscaler in the
/// second: `log2(render width / output width) - 1`, set again (and its whole
/// sampler table made again) whenever the render size changes. That is the
/// bias NVIDIA's DLSS guide (3.5) asks an engine for, and the title's texture
/// streaming already loads levels by it. Dropping it left every texture
/// sampled for the render size: softer than the title means.
///
/// Not known: whether the console's hardware applies the second bias at less
/// than full strength for some textures. It is taken in full, the value the
/// title computed and the guide asks for.
fn lod_bias(first: f32, second: f32) -> f32 {
    let own = |bias: f32| if bias.is_finite() { bias } else { 0.0 };
    (own(first) + own(second)).clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
}

/// Whether `value` of [`SECOND_BIAS`] leaves the second bias out.
fn second_bias_left(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false")
    })
}

/// The second bias to apply for the title's `asked`: said in the log each
/// time the title asks for another one.
fn second_bias(asked: f32) -> f32 {
    static LEFT: OnceLock<bool> = OnceLock::new();
    static SAID: AtomicU32 = AtomicU32::new(0);
    let left = *LEFT.get_or_init(|| second_bias_left(std::env::var(SECOND_BIAS).ok().as_deref()));
    if asked != 0.0 && SAID.swap(asked.to_bits(), Relaxed) != asked.to_bits() {
        tracing::info!(
            asked = format_args!("{asked:+.3}"),
            applied = !left,
            "samplers: the title asks for a texture level bias of its upscaler (the second bias of its samplers; {SECOND_BIAS}=0 drops it)"
        );
    }
    if left { 0.0 } else { asked }
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
pub(crate) fn console(words: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: lod_bias(f(11), second_bias(f(12))),
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host()
}

#[cfg(test)]
mod second_bias_tests {
    use super::*;

    fn bias(first: f32, second: f32) -> f32 {
        let mut w = [0u32; 27];
        w[11] = first.to_bits();
        w[12] = second.to_bits();
        console(&w).MipLODBias
    }

    #[test]
    fn the_titles_upscaler_bias_reaches_the_host() {
        // As read from the running title at 2000 of 3440 pixels.
        let asked = (2000.0f32 / 3440.0).log2() - 1.0;
        assert!((asked + 1.7824).abs() < 1e-3);
        assert_eq!(bias(0.0, asked), asked);
    }

    #[test]
    fn the_two_biases_add_in_the_hosts_range() {
        assert_eq!(bias(-0.5, 0.0), -0.5);
        assert_eq!(bias(-0.5, -1.0), -1.5);
        assert_eq!(bias(1.0, -1.0), 0.0);
        assert_eq!(bias(-10.0, -10.0), D3D12_MIP_LOD_BIAS_MIN);
        assert_eq!(bias(10.0, 10.0), D3D12_MIP_LOD_BIAS_MAX);
    }

    #[test]
    fn a_bias_that_is_no_number_leaves_the_other() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(bias(bad, -1.0), -1.0);
            assert_eq!(bias(-0.5, bad), -0.5);
        }
    }

    #[test]
    fn only_a_plain_no_drops_it() {
        for no in ["0", " off ", "OFF", "false"] {
            assert!(second_bias_left(Some(no)), "{no:?}");
        }
        for yes in [None, Some(""), Some("1"), Some("on"), Some("-1")] {
            assert!(!second_bias_left(yes), "{yes:?}");
        }
    }
}
