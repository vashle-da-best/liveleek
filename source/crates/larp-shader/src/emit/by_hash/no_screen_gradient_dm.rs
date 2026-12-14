// The entries of `by_hash::NO_SCREEN_GRADIENT_DM` (`LARP_NO_SCREEN_GRADIENT=1`): data only, read
// by the code there; not part of the translator's identity (`crate::sources`): each program's
// cache key takes what applies to it (`crate::emit::rules_for`), and only with the switch on.
//
// The screen gradient of the six builds of the final composite (source 97148495) with a
// displacement map (`DM` in their names), which `emit::postfx`'s finder (ported from Darner)
// does not match: they sample the scene and lerp the gradient at the displaced place, not at
// `v4`/`v5`, and load the gradient's constants from 0x2d0 before those from 0x290. The same
// term as in the other six (see `emit/postfx.rs`): the scene colour multiplied by a gradient
// down the screen and one across it, six one-word `v_mul_legacy_f32`, each found by following
// the scene sample (descriptor-table slot 0x4c0) and the gradient's texel loads to the first
// branch after the dword 0x50 is loaded: one operand from the scene, the other from the
// gradient. Each entry makes one a multiply by 1.0 of its scene operand, as the finder does
// in the other builds, so the colour goes on unchanged.
&[
    // PS_CompositeDM, bfd618d6a92d6fbd.
    // v_mul_legacy_f32 v6, v6, v16 at 0x274: v_mul_legacy_f32 v6, 1.0, v16.
    Code { len: 5888, fnv: 0x92cc_9787_45d9_ff21, from: 0x274, to: 0x278, every_host: true, words: &[0x0E0C_20F2] },
    // v_mul_legacy_f32 v6, v6, v12 at 0x284: v_mul_legacy_f32 v6, 1.0, v6.
    Code { len: 5888, fnv: 0x92cc_9787_45d9_ff21, from: 0x284, to: 0x288, every_host: true, words: &[0x0E0C_0CF2] },
    // v_mul_legacy_f32 v12, v12, v17 at 0x2fc: v_mul_legacy_f32 v12, 1.0, v17.
    Code { len: 5888, fnv: 0x92cc_9787_45d9_ff21, from: 0x2fc, to: 0x300, every_host: true, words: &[0x0E18_22F2] },
    // v_mul_legacy_f32 v12, v12, v16 at 0x360: v_mul_legacy_f32 v12, 1.0, v12.
    Code { len: 5888, fnv: 0x92cc_9787_45d9_ff21, from: 0x360, to: 0x364, every_host: true, words: &[0x0E18_18F2] },
    // v_mul_legacy_f32 v19, v16, v18 at 0x3a8: v_mul_legacy_f32 v19, 1.0, v18.
    Code { len: 5888, fnv: 0x92cc_9787_45d9_ff21, from: 0x3a8, to: 0x3ac, every_host: true, words: &[0x0E26_24F2] },
    // v_mul_legacy_f32 v15, v19, v13 at 0x3d4: v_mul_legacy_f32 v15, 1.0, v19.
    Code { len: 5888, fnv: 0x92cc_9787_45d9_ff21, from: 0x3d4, to: 0x3d8, every_host: true, words: &[0x0E1E_26F2] },
    // PS_CompositeNMBDM, 04162eaed327d750.
    // v_mul_legacy_f32 v12, v15, v19 at 0x42c: v_mul_legacy_f32 v12, 1.0, v19.
    Code { len: 5952, fnv: 0x5d31_187e_e21e_0397, from: 0x42c, to: 0x430, every_host: true, words: &[0x0E18_26F2] },
    // v_mul_legacy_f32 v15, v16, v8 at 0x434: v_mul_legacy_f32 v15, 1.0, v8.
    Code { len: 5952, fnv: 0x5d31_187e_e21e_0397, from: 0x434, to: 0x438, every_host: true, words: &[0x0E1E_10F2] },
    // v_mul_legacy_f32 v13, v18, v20 at 0x43c: v_mul_legacy_f32 v13, 1.0, v20.
    Code { len: 5952, fnv: 0x5d31_187e_e21e_0397, from: 0x43c, to: 0x440, every_host: true, words: &[0x0E1A_28F2] },
    // v_mul_legacy_f32 v12, v12, v23 at 0x44c: v_mul_legacy_f32 v12, 1.0, v12.
    Code { len: 5952, fnv: 0x5d31_187e_e21e_0397, from: 0x44c, to: 0x450, every_host: true, words: &[0x0E18_18F2] },
    // v_mul_legacy_f32 v8, v15, v24 at 0x450: v_mul_legacy_f32 v8, 1.0, v15.
    Code { len: 5952, fnv: 0x5d31_187e_e21e_0397, from: 0x450, to: 0x454, every_host: true, words: &[0x0E10_1EF2] },
    // v_mul_legacy_f32 v13, v13, v14 at 0x458: v_mul_legacy_f32 v13, 1.0, v13.
    Code { len: 5952, fnv: 0x5d31_187e_e21e_0397, from: 0x458, to: 0x45c, every_host: true, words: &[0x0E1A_1AF2] },
    // PS_CompositeNoiseDM, 0d516ef9c316e80e.
    // v_mul_legacy_f32 v19, v19, v12 at 0x2f0: v_mul_legacy_f32 v19, 1.0, v12.
    Code { len: 7360, fnv: 0x33ee_0c14_5610_ff30, from: 0x2f0, to: 0x2f4, every_host: true, words: &[0x0E26_18F2] },
    // v_mul_legacy_f32 v12, v20, v13 at 0x304: v_mul_legacy_f32 v12, 1.0, v13.
    Code { len: 7360, fnv: 0x33ee_0c14_5610_ff30, from: 0x304, to: 0x308, every_host: true, words: &[0x0E18_1AF2] },
    // v_mul_legacy_f32 v6, v19, v22 at 0x43c: v_mul_legacy_f32 v6, 1.0, v19.
    Code { len: 7360, fnv: 0x33ee_0c14_5610_ff30, from: 0x43c, to: 0x440, every_host: true, words: &[0x0E0C_26F2] },
    // v_mul_legacy_f32 v13, v12, v23 at 0x440: v_mul_legacy_f32 v13, 1.0, v12.
    Code { len: 7360, fnv: 0x33ee_0c14_5610_ff30, from: 0x440, to: 0x444, every_host: true, words: &[0x0E1A_18F2] },
    // v_mul_legacy_f32 v12, v21, v14 at 0x444: v_mul_legacy_f32 v12, 1.0, v14.
    Code { len: 7360, fnv: 0x33ee_0c14_5610_ff30, from: 0x444, to: 0x448, every_host: true, words: &[0x0E18_1CF2] },
    // v_mul_legacy_f32 v12, v12, v15 at 0x448: v_mul_legacy_f32 v12, 1.0, v12.
    Code { len: 7360, fnv: 0x33ee_0c14_5610_ff30, from: 0x448, to: 0x44c, every_host: true, words: &[0x0E18_18F2] },
    // PS_CompositeNMBNoiseDM, edc1d860ca8cdb6f.
    // v_mul_legacy_f32 v15, v19, v15 at 0x33c: v_mul_legacy_f32 v15, 1.0, v15.
    Code { len: 7424, fnv: 0xdb43_9906_ab2e_fc9e, from: 0x33c, to: 0x340, every_host: true, words: &[0x0E1E_1EF2] },
    // v_mul_legacy_f32 v13, v20, v16 at 0x474: v_mul_legacy_f32 v13, 1.0, v16.
    Code { len: 7424, fnv: 0xdb43_9906_ab2e_fc9e, from: 0x474, to: 0x478, every_host: true, words: &[0x0E1A_20F2] },
    // v_mul_legacy_f32 v14, v21, v17 at 0x488: v_mul_legacy_f32 v14, 1.0, v17.
    Code { len: 7424, fnv: 0xdb43_9906_ab2e_fc9e, from: 0x488, to: 0x48c, every_host: true, words: &[0x0E1C_22F2] },
    // v_mul_legacy_f32 v6, v15, v22 at 0x48c: v_mul_legacy_f32 v6, 1.0, v15.
    Code { len: 7424, fnv: 0xdb43_9906_ab2e_fc9e, from: 0x48c, to: 0x490, every_host: true, words: &[0x0E0C_1EF2] },
    // v_mul_legacy_f32 v13, v13, v23 at 0x490: v_mul_legacy_f32 v13, 1.0, v13.
    Code { len: 7424, fnv: 0xdb43_9906_ab2e_fc9e, from: 0x490, to: 0x494, every_host: true, words: &[0x0E1A_1AF2] },
    // v_mul_legacy_f32 v12, v14, v12 at 0x494: v_mul_legacy_f32 v12, 1.0, v14.
    Code { len: 7424, fnv: 0xdb43_9906_ab2e_fc9e, from: 0x494, to: 0x498, every_host: true, words: &[0x0E18_1CF2] },
    // PS_CompositeDMMaskedLUTs, 7e423c68e6346a24.
    // v_mul_legacy_f32 v19, v19, v12 at 0x2f0: v_mul_legacy_f32 v19, 1.0, v12.
    Code { len: 8832, fnv: 0x39bc_c800_033a_8770, from: 0x2f0, to: 0x2f4, every_host: true, words: &[0x0E26_18F2] },
    // v_mul_legacy_f32 v12, v20, v13 at 0x304: v_mul_legacy_f32 v12, 1.0, v13.
    Code { len: 8832, fnv: 0x39bc_c800_033a_8770, from: 0x304, to: 0x308, every_host: true, words: &[0x0E18_1AF2] },
    // v_mul_legacy_f32 v6, v19, v22 at 0x43c: v_mul_legacy_f32 v6, 1.0, v19.
    Code { len: 8832, fnv: 0x39bc_c800_033a_8770, from: 0x43c, to: 0x440, every_host: true, words: &[0x0E0C_26F2] },
    // v_mul_legacy_f32 v13, v12, v23 at 0x440: v_mul_legacy_f32 v13, 1.0, v12.
    Code { len: 8832, fnv: 0x39bc_c800_033a_8770, from: 0x440, to: 0x444, every_host: true, words: &[0x0E1A_18F2] },
    // v_mul_legacy_f32 v12, v21, v14 at 0x444: v_mul_legacy_f32 v12, 1.0, v14.
    Code { len: 8832, fnv: 0x39bc_c800_033a_8770, from: 0x444, to: 0x448, every_host: true, words: &[0x0E18_1CF2] },
    // v_mul_legacy_f32 v12, v12, v15 at 0x448: v_mul_legacy_f32 v12, 1.0, v12.
    Code { len: 8832, fnv: 0x39bc_c800_033a_8770, from: 0x448, to: 0x44c, every_host: true, words: &[0x0E18_18F2] },
    // PS_CompositeNMBDMMaskedLUTs, 7a5b7c591df68abf.
    // v_mul_legacy_f32 v15, v19, v15 at 0x33c: v_mul_legacy_f32 v15, 1.0, v15.
    Code { len: 8896, fnv: 0x6946_e105_aa2f_10b3, from: 0x33c, to: 0x340, every_host: true, words: &[0x0E1E_1EF2] },
    // v_mul_legacy_f32 v13, v20, v16 at 0x474: v_mul_legacy_f32 v13, 1.0, v16.
    Code { len: 8896, fnv: 0x6946_e105_aa2f_10b3, from: 0x474, to: 0x478, every_host: true, words: &[0x0E1A_20F2] },
    // v_mul_legacy_f32 v14, v21, v17 at 0x488: v_mul_legacy_f32 v14, 1.0, v17.
    Code { len: 8896, fnv: 0x6946_e105_aa2f_10b3, from: 0x488, to: 0x48c, every_host: true, words: &[0x0E1C_22F2] },
    // v_mul_legacy_f32 v6, v15, v22 at 0x48c: v_mul_legacy_f32 v6, 1.0, v15.
    Code { len: 8896, fnv: 0x6946_e105_aa2f_10b3, from: 0x48c, to: 0x490, every_host: true, words: &[0x0E0C_1EF2] },
    // v_mul_legacy_f32 v13, v13, v23 at 0x490: v_mul_legacy_f32 v13, 1.0, v13.
    Code { len: 8896, fnv: 0x6946_e105_aa2f_10b3, from: 0x490, to: 0x494, every_host: true, words: &[0x0E1A_1AF2] },
    // v_mul_legacy_f32 v12, v14, v12 at 0x494: v_mul_legacy_f32 v12, 1.0, v14.
    Code { len: 8896, fnv: 0x6946_e105_aa2f_10b3, from: 0x494, to: 0x498, every_host: true, words: &[0x0E18_1CF2] },
]
