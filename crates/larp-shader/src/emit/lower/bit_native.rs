//! SM 6.6 native DXIL bitfield extract and integer min/max lowering
//! (`LARP_NATIVE_BIT_OPS`: default on for NVIDIA hosts; `0`/`off` disables,
//! `1`/`on` forces on):
//! - `s_bfe_{u32,i32}` / `v_bfe_{u32,i32}` -> DXIL `Ibfe` (51) / `Ubfe` (52)
//! - `v_max_{i32,u32}` / `v_min_{i32,u32}` -> DXIL `IMax` (37) / `IMin` (38) / `UMax` (39) / `UMin` (40)
//! - `v_min3_{i32,u32}` / `v_max3_{i32,u32}` / `v_med3_{i32,u32}` -> native 2/4-op `IMax`/`IMin`/`UMax`/`UMin`

use super::super::bitcode::{Attr, Bin, V, pred};
use super::{Lower, host_nvidia};

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_NATIVE_BIT_OPS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether SM 6.6 native bit/integer min/max DXIL intrinsics are enabled.
/// Defaults to on for NVIDIA hosts; override with `LARP_NATIVE_BIT_OPS=0|1`.
/// Part of the translation: listed in `crate::SWITCHES`.
pub(super) fn native_bit_ops_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_NATIVE_BIT_OPS.get() {
        return on;
    }
    static OVERRIDE: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let over = *OVERRIDE.get_or_init(|| {
        std::env::var("LARP_NATIVE_BIT_OPS").ok().and_then(|v| {
            let s = v.trim();
            if s == "0" || s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("false") {
                Some(false)
            } else if s == "1" || s.eq_ignore_ascii_case("on") || s.eq_ignore_ascii_case("true") {
                Some(true)
            } else {
                None
            }
        })
    });
    over.unwrap_or_else(host_nvidia)
}

impl Lower<'_> {
    /// Native DXIL `Ibfe` (51) / `Ubfe` (52) via `dx.op.tertiary.i32(op, width, offset, value)`.
    ///
    /// When `width_lt32` is true (e.g. `v_bfe_{u32,i32}` where width is 5-bit,
    /// or `s_bfe_{u32,i32}` with constant width < 32), emits a single DXIL op.
    /// Otherwise guards `width >= 32` with `select(width >= 32, a >> (off & 31), bfe)`.
    pub(super) fn bfe_native(
        &mut self,
        a: V,
        off: V,
        width: V,
        signed: bool,
        width_lt32: bool,
    ) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let op = if signed { 51 } else { 52 };
        let res = self
            .s
            .op(c, "tertiary.i32", Attr::ReadNone, i32t, op, &[width, off, a]);
        if width_lt32 {
            return res;
        }
        let k31 = self.s.m.i32(31);
        let k32 = self.s.m.i32(32);
        let off5 = self.s.m.bin(c, Bin::And, off, k31);
        let shift = if signed { Bin::AShr } else { Bin::LShr };
        let full_val = self.s.m.bin(c, shift, a, off5);
        let full = self.s.m.cmp(c, pred::IUGE, width, k32);
        self.s.m.select(c, full, full_val, res)
    }

    /// Native DXIL `IMax` (37) / `IMin` (38) / `UMax` (39) / `UMin` (40).
    pub(super) fn minmax_i32_native(&mut self, name: &str, a: V, b: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let op = match name {
            "v_max_i32" => 37,
            "v_min_i32" => 38,
            "v_max_u32" => 39,
            _ => 40,
        };
        self.s
            .op(c, "binary.i32", Attr::ReadNone, i32t, op, &[a, b])
    }

    /// Native DXIL 3-operand integer `min3` / `max3` / `med3` using
    /// `IMax` (37), `IMin` (38), `UMax` (39), `UMin` (40).
    pub(super) fn minmax3_i32_native(&mut self, name: &str, a: V, b: V, d: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let (min_op, max_op) = if name.ends_with("i32") {
            (38, 37)
        } else {
            (40, 39)
        };
        let mut op2 = |op, x, y| {
            self.s
                .op(c, "binary.i32", Attr::ReadNone, i32t, op, &[x, y])
        };
        match &name[2..6] {
            "min3" => {
                let t = op2(min_op, a, b);
                op2(min_op, t, d)
            }
            "max3" => {
                let t = op2(max_op, a, b);
                op2(max_op, t, d)
            }
            _ => {
                let lo = op2(min_op, a, b);
                let hi = op2(max_op, a, b);
                let t = op2(min_op, hi, d);
                op2(max_op, lo, t)
            }
        }
    }
}
