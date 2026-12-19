//! Startup shader-warmup screen: a 21:9 Miami Vice sunset palms backdrop
//! (uniform zoom-to-fill `cover` across every monitor aspect ratio), a
//! DVD-style colour-cycling bouncing XII logo whose trajectory is tuned to
//! nail exact corners on every supported aspect ratio, and title button-prompt
//! preservation so the title's UI glyphs stay crisp on top.
//!
//! Active only during startup shader warmup and the post-warmup "Press A to
//! continue" hold; once dismissed, all GPU resources are released immediately
//! and gameplay pays a single relaxed atomic read (`active()`).

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{Host, transition};

const WALLPAPER_ZIMG: &[u8] = include_bytes!("assets/warmup_bg.zimg");
const LOGO_ZIMG: &[u8] = include_bytes!("assets/warmup_logo.zimg");

// Lifecycle states stored in `PHASE`.
const PHASE_INACTIVE: u8 = 0;
const PHASE_COMPILING: u8 = 1;
const PHASE_WAITING_FOR_A: u8 = 2;
const PHASE_DISMISSED: u8 = 3;

static PHASE: AtomicU8 = AtomicU8::new(PHASE_INACTIVE);
static READY_SINCE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);
static CONTINUE_WAS_HELD: AtomicBool = AtomicBool::new(false);

/// Minimum grace period after shaders finish before a continue press dismisses
/// the warmup screen, preventing accidental insta-dismiss on a held button.
const READY_GRACE_MS: u64 = 250;

/// Draw count above which the title is unmistakably in active 3D gameplay
/// (auto-dismiss safety net if the user bypassed with mouse/another button).
const AUTO_DISMISS_DRAWS: u32 = 500;

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Opt-out switch: `LARP_NO_WARMUP_BG=1` keeps the plain grey warmup screen.
fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("LARP_NO_WARMUP_BG").unwrap_or_default().trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Whether the Miami Vice warmup backdrop + bouncing XII logo should render on
/// the current present (hot-path single relaxed atomic check).
#[inline]
pub(crate) fn active() -> bool {
    let p = PHASE.load(Ordering::Relaxed);
    p == PHASE_COMPILING || p == PHASE_WAITING_FOR_A
}

/// Whether warmup has finished compiling and is waiting for the user to press A.
#[inline]
pub(crate) fn waiting_for_a() -> bool {
    PHASE.load(Ordering::Relaxed) == PHASE_WAITING_FOR_A
}

/// Activates the warmup screen when startup pipeline compilation (`HOLD`) begins.
/// Idempotent and ignored once the startup screen has been dismissed.
pub(crate) fn begin_compiling() {
    if !enabled() {
        return;
    }
    let _ = PHASE.compare_exchange(PHASE_INACTIVE, PHASE_COMPILING, Ordering::AcqRel, Ordering::Relaxed);
}

/// Transitions from compiling to waiting for `A` once startup warmup finishes,
/// updating the top banner to "Shaders ready — Press A to continue".
pub(crate) fn mark_ready() {
    if !enabled() {
        return;
    }
    let prev = PHASE.load(Ordering::Acquire);
    if prev == PHASE_COMPILING || prev == PHASE_INACTIVE {
        READY_SINCE_MS.store(now_ms(), Ordering::Relaxed);
        CONTINUE_WAS_HELD.store(true, Ordering::Relaxed);
        PHASE.store(PHASE_WAITING_FOR_A, Ordering::Release);
        super::show_at_top(ready_panel());
        tracing::info!("warmup overlay: shaders ready, staying up until A / Enter / Space is pressed");
    }
}

/// Dismisses the warmup screen, hides the top banner, and releases all GPU assets.
pub(crate) fn dismiss() {
    let prev = PHASE.swap(PHASE_DISMISSED, Ordering::AcqRel);
    if prev == PHASE_COMPILING || prev == PHASE_WAITING_FOR_A {
        super::hide_top();
        release_gpu_resources();
        tracing::info!("warmup overlay: dismissed and GPU assets freed");
    }
}

/// Called from `gameinput` with whether gamepad `A` (or keyboard stand-in `A`)
/// is currently held. Does not consume or block the title's input.
pub fn notify_continue_pressed(held: bool) {
    if PHASE.load(Ordering::Relaxed) != PHASE_WAITING_FOR_A {
        return;
    }
    handle_continue_edge(held);
}

/// Called from `host` when a frame submits a large number of 3D draws, acting
/// as a safety auto-dismiss if the title entered gameplay via another button.
pub(crate) fn note_frame_draws(draws: u32) {
    if draws >= AUTO_DISMISS_DRAWS && PHASE.load(Ordering::Relaxed) == PHASE_WAITING_FOR_A {
        dismiss();
    }
}

fn handle_continue_edge(held: bool) {
    let ready_at = READY_SINCE_MS.load(Ordering::Relaxed);
    if now_ms().saturating_sub(ready_at) < READY_GRACE_MS {
        CONTINUE_WAS_HELD.store(held, Ordering::Relaxed);
        return;
    }
    let was_held = CONTINUE_WAS_HELD.swap(held, Ordering::AcqRel);
    if held && !was_held {
        dismiss();
    }
}

/// Polls keyboard (`A`, `Enter`, `Space`) and XInput (`XINPUT_GAMEPAD_A`) while
/// `PHASE_WAITING_FOR_A` is active and our window has foreground focus, so
/// pressing `A` always works even before the title polls `GameInput`.
fn poll_continue_input() {
    if PHASE.load(Ordering::Relaxed) != PHASE_WAITING_FOR_A {
        return;
    }
    let now = now_ms();
    let last = LAST_POLL_MS.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < 16 {
        return;
    }
    LAST_POLL_MS.store(now, Ordering::Relaxed);

    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    // SAFETY: plain queries of the foreground window and process ID.
    let ours = unsafe {
        let w = GetForegroundWindow();
        !w.is_invalid() && GetWindowThreadProcessId(w, Some(&mut pid)) != 0 && pid == std::process::id()
    };
    if !ours {
        return;
    }
    // Keyboard: 'A' (0x41), Enter (0x0D), Space (0x20)
    // SAFETY: plain Win32 key state queries.
    let key_held = unsafe {
        (GetAsyncKeyState(0x41) as u16 & 0x8000 != 0)
            || (GetAsyncKeyState(0x0D) as u16 & 0x8000 != 0)
            || (GetAsyncKeyState(0x20) as u16 & 0x8000 != 0)
    };
    let pad_held = poll_xinput_a();
    handle_continue_edge(key_held || pad_held);
}

#[repr(C)]
#[derive(Default)]
struct XInputGamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

#[repr(C)]
#[derive(Default)]
struct XInputState {
    packet_number: u32,
    gamepad: XInputGamepad,
}

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

fn poll_xinput_a() -> bool {
    const XINPUT_GAMEPAD_A: u16 = 0x1000;
    static FN: OnceLock<Option<XInputGetStateFn>> = OnceLock::new();
    let f = *FN.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
        for dll in [c"xinput1_4.dll", c"xinput9_1_0.dll", c"xinput1_3.dll"] {
            // SAFETY: loading standard system XInput DLLs and resolving `XInputGetState`.
            let module = unsafe { LoadLibraryA(dll.as_ptr().cast()) };
            if !module.is_null() {
                let proc = unsafe { GetProcAddress(module, c"XInputGetState".as_ptr().cast()) };
                if let Some(p) = proc {
                    // SAFETY: matches Win32 `XInputGetState(DWORD, XINPUT_STATE*) -> DWORD`.
                    return Some(unsafe { std::mem::transmute::<_, XInputGetStateFn>(p) });
                }
            }
        }
        None
    });
    let Some(get_state) = f else { return false };
    for idx in 0..4u32 {
        let mut st = XInputState::default();
        // SAFETY: valid stack buffer passed to `XInputGetState`.
        if unsafe { get_state(idx, &mut st) } == 0 && (st.gamepad.buttons & XINPUT_GAMEPAD_A) != 0 {
            return true;
        }
    }
    false
}

/// Top progress banner once shaders are compiled and waiting for `A`.
pub(crate) fn ready_panel() -> super::Panel {
    use super::{Band, Panel, Row, Span, Tone};
    const COLUMNS: u16 = 46;
    let left = "Shaders ready";
    let right = "Press A to continue";
    let right_w = larp_core::i18n::display_width(right) as u16;
    Panel {
        columns: COLUMNS,
        rows: vec![
            Row {
                band: Band::Plain,
                spans: vec![
                    Span { column: 0, text: left.into(), tone: Tone::Now },
                    Span {
                        column: COLUMNS.saturating_sub(right_w),
                        text: right.into(),
                        tone: Tone::Heading,
                    },
                ],
            },
            Row {
                band: Band::Meter {
                    parts: vec![(u16::MAX, [72, 232, 224])],
                    mark: None,
                    thick: 4,
                },
                spans: Vec::new(),
            },
        ],
    }
    .fit(COLUMNS)
}

/// Decoded RGBA8 image (`width * height * 4` bytes, row-major top-to-bottom).
struct DecodedImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Decodes our compact `.zimg` format: `<u32 width><u32 height><u32 bpp><zlib stream>`
/// with horizontal Sub delta filtering per row.
fn decode_zimg(data: &[u8]) -> Option<DecodedImage> {
    if data.len() < 12 {
        return None;
    }
    let width = u32::from_le_bytes(data[0..4].try_into().ok()?);
    let height = u32::from_le_bytes(data[4..8].try_into().ok()?);
    let bpp = u32::from_le_bytes(data[8..12].try_into().ok()?) as usize;
    if width == 0 || height == 0 || (bpp != 3 && bpp != 4) {
        return None;
    }
    let row_bytes = (width as usize).checked_mul(bpp)?;
    let expected = row_bytes.checked_mul(height as usize)?;
    let mut filtered = vec![0u8; expected];
    let mut inflate = zlib_rs::Inflate::new(true, 15);
    let (mut in_pos, mut out_pos) = (12usize, 0usize);
    loop {
        let status = inflate
            .decompress(&data[in_pos..], &mut filtered[out_pos..], zlib_rs::InflateFlush::NoFlush)
            .ok()?;
        let next_in = 12 + inflate.total_in() as usize;
        let next_out = inflate.total_out() as usize;
        match status {
            zlib_rs::Status::StreamEnd => {
                if next_out != expected {
                    return None;
                }
                break;
            }
            zlib_rs::Status::Ok if next_in != in_pos || next_out != out_pos => {
                in_pos = next_in;
                out_pos = next_out;
            }
            _ => return None,
        }
    }
    // Reverse horizontal Sub filter in place.
    for y in 0..height as usize {
        let base = y * row_bytes;
        for x in bpp..row_bytes {
            filtered[base + x] = filtered[base + x].wrapping_add(filtered[base + x - bpp]);
        }
    }
    let rgba = if bpp == 4 {
        filtered
    } else {
        let px = (width as usize) * (height as usize);
        let mut out = Vec::with_capacity(px * 4);
        for chunk in filtered.chunks_exact(3) {
            out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
        }
        out
    };
    Some(DecodedImage { width, height, rgba })
}

/// Uniform zoom-to-fill (`cover`) UV rectangle `(u0, v0, vis_u, vis_v)` for
/// fitting a `src_w x src_h` backdrop into a `dst_w x dst_h` viewport without
/// stretching or letterboxing:
/// - On 21:9, fills edge-to-edge (`vis_u ≈ 1, vis_v ≈ 1`).
/// - On narrower displays (`16:9`, `16:10`, `4:3`), zooms in uniformly and
///   centre-crops left/right (`vis_v = 1, vis_u < 1`).
/// - On wider displays (`32:9`), zooms in uniformly and centre-crops top/bottom
///   (`vis_u = 1, vis_v < 1`).
pub(crate) fn cover_uv_rect(dst_w: u32, dst_h: u32, src_w: u32, src_h: u32) -> [f32; 4] {
    let (dw, dh) = (dst_w.max(1) as f32, dst_h.max(1) as f32);
    let (sw, sh) = (src_w.max(1) as f32, src_h.max(1) as f32);
    let scale = (dw / sw).max(dh / sh);
    let vis_u = ((dw / scale) / sw).clamp(0.0, 1.0);
    let vis_v = ((dh / scale) / sh).clamp(0.0, 1.0);
    let u0 = (1.0 - vis_u) * 0.5;
    let v0 = (1.0 - vis_v) * 0.5;
    [u0, v0, vis_u, vis_v]
}

const fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Picks the closest small coprime `(p, q)` (`1 <= p, q <= 5`) with `q / p ≈ r`
/// where `r = travel_w / travel_h`. In one half-period `T_half`, X completes
/// `p` wall-to-wall crossings and Y completes `q` wall-to-wall crossings so
/// `|vx| / |vy| = (p * travel_w) / (q * travel_h) ≈ 1` (~45° diagonal) AND
/// both axes reach a wall simultaneously (exact corner hit) every `T_half`!
fn choose_corner_ratio(travel_w: f32, travel_h: f32) -> (u32, u32) {
    let r = (travel_w / travel_h.max(1.0)).clamp(0.2, 5.0);
    let mut best = (1u32, 1u32);
    let mut best_err = f32::INFINITY;
    for p in 1..=5u32 {
        for q in 1..=5u32 {
            if gcd(p, q) != 1 {
                continue;
            }
            // Compare log-ratio so symmetric over/under ratios are weighted equally.
            let err = ((q as f32 / p as f32) / r).ln().abs();
            if err < best_err {
                best_err = err;
                best = (p, q);
            }
        }
    }
    best
}

/// Triangle wave mapping `u >= 0` onto `[0, 1]`, hitting exact `0.0` at even
/// integers and exact `1.0` at odd integers.
#[inline]
fn triangle_wave(u: f64) -> f64 {
    let m = u.rem_euclid(2.0);
    if m <= 1.0 { m } else { 2.0 - m }
}

/// Miami Vice neon palette cycled on each wall bounce (index 0 keeps the
/// original cyan/violet/magenta XII gradient untouched).
const PALETTE: [[f32; 3]; 8] = [
    [1.00, 1.00, 1.00], // 0: Original XII gradient
    [0.14, 0.96, 1.00], // 1: Electric Vice Cyan
    [1.00, 0.18, 0.76], // 2: Hot Miami Magenta
    [1.00, 0.54, 0.14], // 3: Sunset Tangerine
    [0.68, 0.30, 1.00], // 4: Neon Ultraviolet
    [0.20, 1.00, 0.66], // 5: Tropical Mint
    [1.00, 0.34, 0.44], // 6: Flamingo Coral
    [1.00, 0.86, 0.24], // 7: Laser Gold
];

/// DVD-style bouncing logo state with guaranteed corner hits on every viewport.
#[derive(Debug, Clone)]
pub(crate) struct Bouncer {
    viewport: (u32, u32),
    logo_size: (f32, f32),
    travel: (f32, f32),
    p: u32,
    q: u32,
    /// Duration of one half-cycle (corner-to-corner) in seconds.
    half_period_s: f64,
    /// Elapsed phase time in seconds (starts at `0.37 * half_period_s`).
    elapsed_s: f64,
    last_x_crossings: u64,
    last_y_crossings: u64,
    color_idx: usize,
    /// Remaining seconds of bright corner-hit glow pulse.
    corner_flash_s: f32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct LogoFrame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub tint: [f32; 3],
    pub tint_mix: f32,
    pub corner_flash: f32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub color_idx: usize,
}

impl Bouncer {
    pub(crate) fn new(dst_w: u32, dst_h: u32, logo_aspect: f32) -> Self {
        let logo_h = (dst_h as f32 * 0.11).round().clamp(64.0, 210.0).min(dst_h as f32 * 0.35);
        let logo_w = (logo_h * logo_aspect).round().min(dst_w as f32 * 0.35);
        let travel_w = (dst_w as f32 - logo_w).max(1.0);
        let travel_h = (dst_h as f32 - logo_h).max(1.0);
        let (p, q) = choose_corner_ratio(travel_w, travel_h);
        // Smooth classic DVD speed: ~20% of viewport height per second along Y.
        let vy = (dst_h as f64 * 0.20).max(90.0);
        let half_period_s = (f64::from(q) * f64::from(travel_h) / vy).max(3.0);
        // Start mid-cycle so the logo launches diagonally from inside the screen
        // and nails its first exact corner ~63% of one half-period later.
        let start_s = half_period_s * 0.37;
        let x_cross = ((f64::from(p) * start_s) / half_period_s).floor() as u64;
        let y_cross = ((f64::from(q) * start_s) / half_period_s).floor() as u64;
        Self {
            viewport: (dst_w, dst_h),
            logo_size: (logo_w, logo_h),
            travel: (travel_w, travel_h),
            p,
            q,
            half_period_s,
            elapsed_s: start_s,
            last_x_crossings: x_cross,
            last_y_crossings: y_cross,
            color_idx: 0,
            corner_flash_s: 0.0,
        }
    }

    pub(crate) fn step(&mut self, dt_s: f64) -> LogoFrame {
        let dt = dt_s.clamp(0.0, 0.1);
        self.elapsed_s += dt;
        let ux = (f64::from(self.p) * self.elapsed_s) / self.half_period_s;
        let uy = (f64::from(self.q) * self.elapsed_s) / self.half_period_s;
        let xc = ux.floor() as u64;
        let yc = uy.floor() as u64;
        let x_hit = xc > self.last_x_crossings;
        let y_hit = yc > self.last_y_crossings;
        if x_hit || y_hit {
            let hits = xc.saturating_sub(self.last_x_crossings) + yc.saturating_sub(self.last_y_crossings);
            self.color_idx = (self.color_idx + hits.max(1) as usize) % PALETTE.len();
            // Simultaneous X & Y bounce = exact corner hit!
            if x_hit && y_hit {
                self.corner_flash_s = 0.70;
            }
            self.last_x_crossings = xc;
            self.last_y_crossings = yc;
        }
        self.corner_flash_s = (self.corner_flash_s - dt as f32).max(0.0);
        let x = (triangle_wave(ux) as f32) * self.travel.0;
        let y = (triangle_wave(uy) as f32) * self.travel.1;
        LogoFrame {
            x,
            y,
            w: self.logo_size.0,
            h: self.logo_size.1,
            tint: PALETTE[self.color_idx],
            tint_mix: if self.color_idx == 0 { 0.0 } else { 0.78 },
            corner_flash: (self.corner_flash_s / 0.70).clamp(0.0, 1.0),
            color_idx: self.color_idx,
        }
    }
}

// ---------------------------------------------------------------------------
// D3D12 Warmup Composite Pass (Root SRVs only, zero descriptor heap changes)
// ---------------------------------------------------------------------------

const HLSL_SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=28, b0), SRV(t0), SRV(t1), SRV(t2)"

cbuffer Params : register(b0) {
    uint dst_w;
    uint dst_h;
    uint bg_w;
    uint bg_h;
    uint logo_w;
    uint logo_h;
    uint back_pitch;
    uint back_fmt;      // 0 = RGBA8, 1 = BGRA8, 2 = RGB10A2, 3 = RGBA16F
    float uv_u0;
    float uv_v0;
    float uv_du;
    float uv_dv;
    float lx;
    float ly;
    float lw;
    float lh;
    float tint_r;
    float tint_g;
    float tint_b;
    float tint_mix;
    float corner_flash;
    uint linear_out;
    uint pq_out;
    float paper_white;
    uint pad0;
    uint pad1;
    uint pad2;
    uint pad3;
};

ByteAddressBuffer bg_buf : register(t0);
ByteAddressBuffer logo_buf : register(t1);
ByteAddressBuffer back_buf : register(t2);

static const float PQ_M1 = 0.1593017578125, PQ_M2 = 78.84375;
static const float PQ_C1 = 0.8359375, PQ_C2 = 18.8515625, PQ_C3 = 18.6875;
static const float3x3 BT709_TO_BT2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
};

float4 unpack_rgba8(uint w) {
    return float4(w & 255, (w >> 8) & 255, (w >> 16) & 255, w >> 24) / 255.0;
}

float4 sample_rgba8_bilinear(ByteAddressBuffer buf, uint bw, uint bh, float2 uv) {
    float2 fc = uv * float2(bw, bh) - 0.5;
    int2 p0 = int2(floor(fc));
    float2 f = frac(fc);
    int2 c00 = clamp(p0, int2(0, 0), int2(bw - 1, bh - 1));
    int2 c10 = clamp(p0 + int2(1, 0), int2(0, 0), int2(bw - 1, bh - 1));
    int2 c01 = clamp(p0 + int2(0, 1), int2(0, 0), int2(bw - 1, bh - 1));
    int2 c11 = clamp(p0 + int2(1, 1), int2(0, 0), int2(bw - 1, bh - 1));
    uint pitch = bw * 4;
    float4 s00 = unpack_rgba8(buf.Load(c00.y * pitch + c00.x * 4));
    float4 s10 = unpack_rgba8(buf.Load(c10.y * pitch + c10.x * 4));
    float4 s01 = unpack_rgba8(buf.Load(c01.y * pitch + c01.x * 4));
    float4 s11 = unpack_rgba8(buf.Load(c11.y * pitch + c11.x * 4));
    return lerp(lerp(s00, s10, f.x), lerp(s01, s11, f.x), f.y);
}

float3 load_back_raw(int2 p) {
    int2 c = clamp(p, int2(0, 0), int2(dst_w - 1, dst_h - 1));
    if (back_fmt == 3) {
        uint off = uint(c.y) * back_pitch + uint(c.x) * 8;
        uint w0 = back_buf.Load(off);
        uint w1 = back_buf.Load(off + 4);
        return float3(f16tof32(w0 & 0xFFFF), f16tof32(w0 >> 16), f16tof32(w1 & 0xFFFF));
    }
    uint w = back_buf.Load(uint(c.y) * back_pitch + uint(c.x) * 4);
    if (back_fmt == 1) {
        return float3((w >> 16) & 255, (w >> 8) & 255, w & 255) / 255.0;
    }
    if (back_fmt == 2) {
        return float3(w & 1023, (w >> 10) & 1023, (w >> 20) & 1023) / 1023.0;
    }
    return float3(w & 255, (w >> 8) & 255, (w >> 16) & 255) / 255.0;
}

float3 encode_srgb_to_output(float3 c) {
    c = saturate(c);
    if (linear_out != 0) {
        float3 lo = c / 12.92;
        float3 hi = pow((c + 0.055) / 1.055, 2.4);
        return lerp(hi, lo, step(c, 0.04045));
    }
    if (pq_out != 0) {
        float3 lin = mul(BT709_TO_BT2020, pow(c, 2.2)) * (paper_white / 10000.0);
        float3 q = pow(saturate(lin), PQ_M1);
        return pow((PQ_C1 + PQ_C2 * q) / (1.0 + PQ_C3 * q), PQ_M2);
    }
    return c;
}

float3 median3(float3 a, float3 b, float3 c) {
    return max(min(a, b), min(max(a, b), c));
}

[RootSignature(RS)]
float4 vs_main(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}

[RootSignature(RS)]
float4 ps_main(float4 pos : SV_Position) : SV_Target {
    int2 px = int2(pos.xy);
    float2 screen_uv = pos.xy / float2(dst_w, dst_h);

    // 1. 21:9 Miami Vice Sunset Palms backdrop (uniform zoom-to-fill cover).
    float2 bg_uv = float2(uv_u0 + screen_uv.x * uv_du, uv_v0 + screen_uv.y * uv_dv);
    float3 col = sample_rgba8_bilinear(bg_buf, bg_w, bg_h, bg_uv).rgb;

    // 2. DVD-style colour-cycling bouncing XII logo (palm silhouettes preserved).
    float2 rel = (pos.xy - float2(lx, ly)) / float2(max(lw, 1.0), max(lh, 1.0));
    if (rel.x >= 0.0 && rel.x <= 1.0 && rel.y >= 0.0 && rel.y <= 1.0) {
        float4 logo = sample_rgba8_bilinear(logo_buf, logo_w, logo_h, rel);
        float luma = dot(logo.rgb, float3(0.299, 0.587, 0.114));
        float3 tinted = lerp(logo.rgb, saturate(luma * float3(tint_r, tint_g, tint_b) * 1.48), tint_mix);
        // Brief neon glow pulse when hitting an exact corner.
        tinted = saturate(tinted + corner_flash * 0.35 * luma * float3(tint_r, tint_g, tint_b));
        col = lerp(col, tinted, logo.a);
    }

    // Encode wallpaper + logo into the swap-chain's colour space before
    // preserving the title's button prompts on top (already in swap-chain space).
    float3 out_col = encode_srgb_to_output(col);

    // 3. Preserve title button prompts / UI glyphs drawn over the grey screen.
    // On ultrawide monitors the title draws a centred 16:9 dark-grey canvas
    // flanked by black pillarboxes. Sample both the outer edge (`edge_bg`) and
    // three interior points of the 16:9 canvas (`center_bg`), treating pixels
    // matching EITHER uniform backdrop as replaceable background so the Miami
    // Vice wallpaper + XII logo fill the entire screen while bright/coloured
    // button prompts (e.g. "ACCOUNT PICKER [F]  PLAYER [Space]") stay on top.
    float3 e0 = load_back_raw(int2(12, 12));
    float3 e1 = load_back_raw(int2(int(dst_w) - 13, 12));
    float3 e2 = load_back_raw(int2(12, int(dst_h) / 2));
    float3 edge_bg = median3(e0, e1, e2);

    float3 c0 = load_back_raw(int2(int(dst_w) / 2, int(dst_h) / 2));
    float3 c1 = load_back_raw(int2(int(dst_w * 35 / 100), int(dst_h * 35 / 100)));
    float3 c2 = load_back_raw(int2(int(dst_w * 65 / 100), int(dst_h * 35 / 100)));
    float3 center_bg = median3(c0, c1, c2);

    float3 orig = load_back_raw(px);

    // Threshold scales gently for HDR linear buffers where paper_white can exceed 1.0.
    float thresh_scale = (linear_out != 0) ? max(paper_white / 80.0, 1.0) : 1.0;
    float diff = min(length(orig - edge_bg), length(orig - center_bg)) / thresh_scale;
    float prompt_mask = smoothstep(0.08, 0.20, diff);

    // Subtle dark halo behind preserved button prompts so white glyphs read crisply.
    float halo = 0.0;
    if (prompt_mask < 0.99) {
        float3 n1 = load_back_raw(px + int2(2, 0));
        float3 n2 = load_back_raw(px + int2(-2, 0));
        float3 n3 = load_back_raw(px + int2(0, 2));
        float3 n4 = load_back_raw(px + int2(0, -2));
        float d1 = min(length(n1 - edge_bg), length(n1 - center_bg)) / thresh_scale;
        float d2 = min(length(n2 - edge_bg), length(n2 - center_bg)) / thresh_scale;
        float d3 = min(length(n3 - edge_bg), length(n3 - center_bg)) / thresh_scale;
        float d4 = min(length(n4 - edge_bg), length(n4 - center_bg)) / thresh_scale;
        halo = smoothstep(0.10, 0.24, max(max(d1, d2), max(d3, d4)));
    }
    out_col *= lerp(1.0, 0.40, halo * (1.0 - prompt_mask));
    out_col = lerp(out_col, orig, prompt_mask);
    return float4(out_col, 1.0);
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    vs: Vec<u8>,
    ps: Vec<u8>,
    made: Mutex<Vec<(i32, Option<ID3D12PipelineState>)>>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
unsafe impl Sync for Pass {}

fn pass(host: &Host) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let made = || -> windows::core::Result<Pass> {
            let vs = crate::host::compile(HLSL_SOURCE, s!("vs_main"), s!("vs_5_1"))?;
            let ps = crate::host::compile(HLSL_SOURCE, s!("ps_main"), s!("ps_5_1"))?;
            // SAFETY: root signature embedded in compiled pixel shader.
            let root: ID3D12RootSignature = unsafe { host.device.CreateRootSignature(0, &ps[..])? };
            Ok(Pass { root, vs, ps, made: Mutex::default() })
        };
        made()
            .inspect_err(|e| tracing::warn!(error = %e, "warmup overlay: failed to compile composite pass"))
            .ok()
    })
    .as_ref()
}

fn pipeline(host: &Host, pass: &Pass, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
    let mut made = pass.made.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, p)) = made.iter().find(|m| m.0 == format.0) {
        return p.clone();
    }
    let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
        pShaderBytecode: bytes.as_ptr().cast(),
        BytecodeLength: bytes.len(),
    };
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: false.into(),
        RenderTargetWriteMask: 0x7,
        ..Default::default()
    };
    let mut formats = [DXGI_FORMAT(0); 8];
    formats[0] = format;
    // SAFETY: valid descriptors pointing at static bytecode slices.
    let p = unsafe {
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&pass.root),
            VS: code(&pass.vs[..]),
            PS: code(&pass.ps[..]),
            BlendState: blend,
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            RTVFormats: formats,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        host.device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc)
    }
    .inspect_err(|e| tracing::warn!(error = %e, format = format.0, "warmup overlay: no PSO for format"))
    .ok();
    made.push((format.0, p.clone()));
    p
}

fn format_code(format: DXGI_FORMAT) -> Option<(u32, u32)> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM => Some((0, 4)),
        DXGI_FORMAT_B8G8R8A8_UNORM => Some((1, 4)),
        DXGI_FORMAT_R10G10B10A2_UNORM => Some((2, 4)),
        DXGI_FORMAT_R16G16B16A16_FLOAT => Some((3, 8)),
        _ => None,
    }
}

/// GPU-side resources kept ONLY while the warmup screen is active; dropped
/// immediately upon dismissal so gameplay carries zero memory overhead.
pub(super) struct WarmupAssets {
    bg: ID3D12Resource,
    bg_dims: (u32, u32),
    logo: ID3D12Resource,
    logo_dims: (u32, u32),
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for WarmupAssets {}
unsafe impl Sync for WarmupAssets {}

/// GPU `DEFAULT` buffer holding a snapshot copy of the swap-chain backbuffer
/// for button-prompt preservation (recreated only on resolution/format change).
pub(super) struct BackSnapshot {
    resource: ID3D12Resource,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    pitch: u32,
    in_srv_state: AtomicBool,
}
// SAFETY: D3D12 resources are free-threaded; state mutated under `GPU_STATE` lock.
unsafe impl Send for BackSnapshot {}
unsafe impl Sync for BackSnapshot {}

struct GpuState {
    assets: Option<Arc<WarmupAssets>>,
    snapshot: Option<Arc<BackSnapshot>>,
    bouncer: Option<Bouncer>,
    last_frame: Option<Instant>,
    init_failed: bool,
}

static GPU_STATE: Mutex<GpuState> = Mutex::new(GpuState {
    assets: None,
    snapshot: None,
    bouncer: None,
    last_frame: None,
    init_failed: false,
});

fn release_gpu_resources() {
    let mut g = GPU_STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.assets = None;
    g.snapshot = None;
    g.bouncer = None;
    g.last_frame = None;
}

fn upload_decoded(host: &Host, img: &DecodedImage) -> Option<ID3D12Resource> {
    let bytes = img.rgba.len() as u64;
    let (res, ptr) = host.upload_buffer(crate::hostmem::Pool::Upload, bytes)?;
    // SAFETY: `ptr` is persistently mapped for at least `bytes` bytes.
    unsafe { std::ptr::copy_nonoverlapping(img.rgba.as_ptr(), ptr, img.rgba.len()) };
    Some(res)
}

fn make_default_buffer(host: &Host, size: u64) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: valid heap and buffer description on live D3D12 device.
    unsafe {
        host.device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut out,
            )
            .ok()?;
    }
    out
}

/// Token keeping warmup GPU buffers alive until the presenting command list retires.
#[allow(dead_code)]
pub(super) struct WarmupHeld {
    assets: Arc<WarmupAssets>,
    snapshot: Arc<BackSnapshot>,
}

/// Records the Miami Vice warmup backdrop + bouncing XII logo + button prompt
/// preservation onto `back` (which enters and exits in `COPY_DEST`).
pub(super) fn record(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    format: DXGI_FORMAT,
    width: u32,
    height: u32,
) -> Option<WarmupHeld> {
    if !active() || width < 64 || height < 64 {
        return None;
    }
    poll_continue_input();
    if !active() {
        return None;
    }
    let (back_fmt, bpp) = format_code(format)?;
    let pass = pass(host)?;
    let pso = pipeline(host, pass, format)?;

    let mut g = GPU_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.init_failed {
        return None;
    }
    if g.assets.is_none() {
        let Some(bg_img) = decode_zimg(WALLPAPER_ZIMG) else {
            tracing::warn!("warmup overlay: failed to decode embedded wallpaper");
            g.init_failed = true;
            return None;
        };
        let Some(logo_img) = decode_zimg(LOGO_ZIMG) else {
            tracing::warn!("warmup overlay: failed to decode embedded XII logo");
            g.init_failed = true;
            return None;
        };
        let (Some(bg), Some(logo)) = (upload_decoded(host, &bg_img), upload_decoded(host, &logo_img)) else {
            tracing::warn!("warmup overlay: failed to upload warmup GPU buffers");
            g.init_failed = true;
            return None;
        };
        g.assets = Some(Arc::new(WarmupAssets {
            bg,
            bg_dims: (bg_img.width, bg_img.height),
            logo,
            logo_dims: (logo_img.width, logo_img.height),
        }));
    }
    let assets = Arc::clone(g.assets.as_ref()?);

    let pitch = (width * bpp).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
    let need_bytes = u64::from(pitch) * u64::from(height);
    let snap_matches = g.snapshot.as_ref().is_some_and(|s| {
        s.width == width && s.height == height && s.format == format && s.pitch == pitch
    });
    if !snap_matches {
        let res = make_default_buffer(host, need_bytes)?;
        g.snapshot = Some(Arc::new(BackSnapshot {
            resource: res,
            width,
            height,
            format,
            pitch,
            in_srv_state: AtomicBool::new(false),
        }));
    }
    let snapshot = Arc::clone(g.snapshot.as_ref()?);
    let snap_was_srv = snapshot.in_srv_state.swap(true, Ordering::AcqRel);

    let logo_aspect = assets.logo_dims.0 as f32 / assets.logo_dims.1.max(1) as f32;
    let now = Instant::now();
    let dt = g
        .last_frame
        .replace(now)
        .map_or(0.0, |prev| now.duration_since(prev).as_secs_f64());
    let bouncer = g.bouncer.get_or_insert_with(|| Bouncer::new(width, height, logo_aspect));
    if bouncer.viewport != (width, height) {
        *bouncer = Bouncer::new(width, height, logo_aspect);
    }
    let lf = bouncer.step(dt);
    drop(g);

    let uv = cover_uv_rect(width, height, assets.bg_dims.0, assets.bg_dims.1);
    let linear_out = u32::from(format == DXGI_FORMAT_R16G16B16A16_FLOAT);
    let pq_out = u32::from(format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active());
    let paper_white = crate::hdr::paper_white();

    let constants: [u32; 28] = [
        width,
        height,
        assets.bg_dims.0,
        assets.bg_dims.1,
        assets.logo_dims.0,
        assets.logo_dims.1,
        pitch,
        back_fmt,
        uv[0].to_bits(),
        uv[1].to_bits(),
        uv[2].to_bits(),
        uv[3].to_bits(),
        lf.x.to_bits(),
        lf.y.to_bits(),
        lf.w.to_bits(),
        lf.h.to_bits(),
        lf.tint[0].to_bits(),
        lf.tint[1].to_bits(),
        lf.tint[2].to_bits(),
        lf.tint_mix.to_bits(),
        lf.corner_flash.to_bits(),
        linear_out,
        pq_out,
        paper_white.to_bits(),
        0,
        0,
        0,
        0,
    ];

    let rtv = host.rtv(0, Some(back), None);
    let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
        Offset: 0,
        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
            Format: format,
            Width: width,
            Height: height,
            Depth: 1,
            RowPitch: pitch,
        },
    };
    let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed pointer kept alive via `WarmupHeld`.
        pResource: unsafe { std::mem::transmute_copy(&snapshot.resource) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
    };
    let src_loc = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed pointer to live backbuffer.
        pResource: unsafe { std::mem::transmute_copy(back) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    let rect = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };

    // SAFETY: open command list, live resources, `back` enters and exits in `COPY_DEST`.
    unsafe {
        if snap_was_srv {
            list.ResourceBarrier(&[
                transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(
                    &snapshot.resource,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
            ]);
        } else {
            list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
        }
        list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
        list.ResourceBarrier(&[
            transition(back, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
            transition(
                &snapshot.resource,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            ),
        ]);
        list.SetGraphicsRootSignature(&pass.root);
        list.SetPipelineState(&pso);
        list.SetGraphicsRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
        list.SetGraphicsRootShaderResourceView(1, assets.bg.GetGPUVirtualAddress());
        list.SetGraphicsRootShaderResourceView(2, assets.logo.GetGPUVirtualAddress());
        list.SetGraphicsRootShaderResourceView(3, snapshot.resource.GetGPUVirtualAddress());
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        list.RSSetScissorRects(&[rect]);
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list.DrawInstanced(3, 1, 0, 0);
        list.ResourceBarrier(&[transition(
            back,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
    }

    Some(WarmupHeld { assets, snapshot })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_warmup_assets_decode_cleanly() {
        let bg = decode_zimg(WALLPAPER_ZIMG).expect("wallpaper zimg must decode");
        assert_eq!((bg.width, bg.height), (1920, 810));
        assert_eq!(bg.rgba.len(), 1920 * 810 * 4);
        assert!(bg.rgba.chunks_exact(4).all(|px| px[3] == 255));

        let logo = decode_zimg(LOGO_ZIMG).expect("XII logo zimg must decode");
        assert_eq!((logo.width, logo.height), (245, 171));
        assert_eq!(logo.rgba.len(), 245 * 171 * 4);
        assert!(logo.rgba.chunks_exact(4).any(|px| px[3] == 0));
        assert!(logo.rgba.chunks_exact(4).any(|px| px[3] > 200));
    }

    #[test]
    fn cover_uv_zooms_to_fill_across_all_monitor_aspect_ratios() {
        // 21:9 exact match: full-bleed
        let uv_21_9 = cover_uv_rect(3440, 1440, 1920, 810);
        assert!(uv_21_9[2] > 0.99 && uv_21_9[3] > 0.99);

        // 16:9: zooms in uniformly, centre-crops left/right
        let uv_16_9 = cover_uv_rect(2560, 1440, 1920, 810);
        assert!((uv_16_9[3] - 1.0).abs() < 1e-4, "16:9 must use full height");
        assert!((uv_16_9[2] - 0.75).abs() < 1e-3, "16:9 must crop width to 75%");
        assert!((uv_16_9[0] - 0.125).abs() < 1e-3, "16:9 must centre horizontally");

        // 16:10 & 4:3: zoom in further horizontally, never distort
        let uv_16_10 = cover_uv_rect(2560, 1600, 1920, 810);
        assert!((uv_16_10[3] - 1.0).abs() < 1e-4);
        assert!(uv_16_10[2] < uv_16_9[2]);

        let uv_4_3 = cover_uv_rect(1600, 1200, 1920, 810);
        assert!((uv_4_3[3] - 1.0).abs() < 1e-4);
        assert!(uv_4_3[2] < uv_16_10[2]);

        // 32:9 super-ultrawide: zooms in uniformly, centre-crops top/bottom
        let uv_32_9 = cover_uv_rect(5120, 1440, 1920, 810);
        assert!((uv_32_9[2] - 1.0).abs() < 1e-4, "32:9 must use full width");
        assert!(uv_32_9[3] < 0.70, "32:9 must zoom/crop vertically");
        assert!((uv_32_9[1] - (1.0 - uv_32_9[3]) * 0.5).abs() < 1e-4);
    }

    #[test]
    fn bouncer_nails_exact_corners_and_cycles_colors_on_all_aspect_ratios() {
        let logo_aspect = 245.0 / 171.0;
        let viewports = [
            ("4:3", 1600u32, 1200u32),
            ("16:10", 2560, 1600),
            ("16:9", 2560, 1440),
            ("21:9", 3440, 1440),
            ("32:9", 5120, 1440),
        ];
        for (label, w, h) in viewports {
            let mut b = Bouncer::new(w, h, logo_aspect);
            // Diagonal ratio |vx| / |vy| should stay close to 1.0 (classic ~45° DVD feel).
            let vx_over_vy = (b.p as f32 * b.travel.0) / (b.q as f32 * b.travel.1);
            assert!(
                (0.75..=1.35).contains(&vx_over_vy),
                "{label}: diagonal ratio {vx_over_vy} too far from 1.0 (p={}, q={})",
                b.p,
                b.q
            );

            // Simulate two full half-periods at 60 Hz and verify corner hits + color cycling.
            let steps = ((b.half_period_s * 2.2) / (1.0 / 60.0)).ceil() as usize;
            let mut corner_hits = 0usize;
            let mut seen_colors = std::collections::HashSet::new();
            for _ in 0..steps {
                let f = b.step(1.0 / 60.0);
                assert!(f.x >= -0.01 && f.x <= b.travel.0 + 0.01);
                assert!(f.y >= -0.01 && f.y <= b.travel.1 + 0.01);
                seen_colors.insert(f.color_idx);
                let near_x_edge = f.x <= 8.0 || (b.travel.0 - f.x) <= 8.0;
                let near_y_edge = f.y <= 8.0 || (b.travel.1 - f.y) <= 8.0;
                if near_x_edge && near_y_edge && f.corner_flash > 0.9 {
                    corner_hits += 1;
                }
            }
            assert!(corner_hits >= 2, "{label}: expected >=2 corner hits, got {corner_hits}");
            assert!(seen_colors.len() >= 3, "{label}: expected color cycling, got {:?}", seen_colors);
        }
    }
}
