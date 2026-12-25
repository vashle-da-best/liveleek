# opus-pure in Liveleek

This is [opus-pure](https://github.com/stephenberry/opus-pure) 0.2.4 (BSD-3-Clause, see LICENSE and
ATTRIBUTION.md) as published on crates.io, without its tests, examples and benchmarks, plus AVX2 code
for the decoder's heaviest loops. Every place we changed is marked `Liveleek:` in the source.

The rule for all of it: the samples are the same to the last bit. Floating-point operations keep the
published code's order and are never fused; integer sums may be reordered. `opus_pure::set_fast(false)`
(`LARP_OPUS_SIMD=0`) runs the published code, and so does a processor without AVX2.

- `silk/resampler.rs`: 16 to 48 kHz, both channels in one pass; mono once when both channels stand the same.
- `silk/decode_core.rs`: 16-tap synthesis filter turned round, long-term prediction, output scaling.
- `decoder.rs`: speech to float in one pass, no clearing of what is overwritten.
- `celt/kiss_fft.rs`, `celt/mdct.rs`: the butterflies and both rotations.
- `celt/mod.rs`: post-filter inside the decode buffer, its transition vectorised, mono synthesised once.
- `celt/bands.rs`, `celt/pvq.rs`: noise fill, wide rotations, remembered rotation angles.

Tried and left out: a branch-free excitation loop (no gain) and the turned-round filter at 10 taps
(slower than the scalar loop when built for x86-64-v3).
