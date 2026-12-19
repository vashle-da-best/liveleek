//! Static GFX10 IR analysis for OMM draw-to-BLAS capture.
//!
//! Derives per-stream header descriptors (`Root::View`), compute-skinned position
//! buffer offsets (`vfmt=6`), and alpha-kill pixel shader `ResourceHeap` / table
//! texture sources directly from decoded [`larp_shader::NativeProgram`] IR.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use larp_shader::emit::omm_bake::UvFormat;
use larp_shader::gfx10::{Fields, Operand};
use larp_shader::ir::{self, Inst, Reg, Value};
use larp_shader::native::StageIo;
use larp_shader::{Container, FourCC, HwStage, NativeProgram, RootParam, RootType, native_programs, resource, structure};

/// Static OMM capture metadata extracted from a translated console stage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OmmStageMeta {
    pub(crate) resource_heap: bool,
    pub(crate) geom: Option<OmmGeomMeta>,
    pub(crate) ps: Option<OmmPsMeta>,
}

/// Geometry-stage (`Vs` / `Ms`) OMM stream and skinned-position metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OmmGeomMeta {
    /// Stream-header descriptor buffers read through `Root::View(slot)`.
    pub(crate) stream_headers: Vec<OmmStreamHeaderSpec>,
    /// Compute-skinned position buffers (`buffer_load_dwordx3` feeding `SV_Position`).
    pub(crate) skinned_positions: Vec<OmmSkinnedPosSpec>,
}

/// Describes a packed per-stream header buffer bound at `Root::View(root_srv_slot)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OmmStreamHeaderSpec {
    pub(crate) root_srv_slot: u8,
    /// Byte offset in the stream-header table holding the position stream.
    pub(crate) pos_hdr_byte: Option<u32>,
    /// Byte offset inside each position vertex (normally 0).
    pub(crate) pos_elem_offset: u32,
    /// Candidate UV streams read from this `Root::View(root_srv_slot)`, ordered by relevance.
    pub(crate) uv_streams: Vec<OmmHeaderUvSpec>,
}

/// Describes one UV stream descriptor inside a `Root::View` stream-header table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OmmHeaderUvSpec {
    pub(crate) hdr_byte: u32,
    pub(crate) uv_offset: u32,
    /// UV format when decoded vertex stride == 4.
    pub(crate) fmt_4b: Option<UvFormat>,
    /// UV format when decoded vertex stride >= 8.
    pub(crate) fmt_8b: Option<UvFormat>,
    /// True when this load reaches an exported `TEXCOORD` output.
    pub(crate) feeds_texcoord: bool,
    /// Minimum exported `TEXCOORD` index (or parameter slot when no OSG1 signature exists).
    pub(crate) min_texcoord: u32,
}

/// Describes a compute-skinned position buffer (`vfmt=6 stride=12`) read by `Ms`/`Vs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OmmSkinnedPosSpec {
    pub(crate) buf: OmmBufSource,
    /// Uniform byte offset expression inside `buf`: `((word << shift) & mask) + add`.
    pub(crate) offset: Option<OmmOffsetExpr>,
}

/// Where a buffer descriptor or constant scalar lives in the draw's bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OmmBufSource {
    /// Fixed slot in the shader-visible CBV_SRV_UAV descriptor heap (`ResourceDescriptorHeap[slot]`).
    HeapFixed(u32),
    /// Descriptor inside `Root::Table(root_param)` at `byte_off` bytes from table base.
    TableFixed { root_param: u8, byte_off: u32 },
    /// Raw buffer or CBV bound at `Root::View(slot)`.
    RootView { slot: u8 },
}

/// Reads a 32-bit word from `src` and extracts `(word << shift) & mask`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OmmScalarWordSpec {
    pub(crate) src: OmmWordLoc,
    pub(crate) shift: u8,
    pub(crate) mask: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OmmWordLoc {
    RootConstant { slot: u8, dword: u32 },
    BufferDword { buf: OmmBufSource, byte_off: u32 },
}

/// Byte offset expression inside a buffer: `word_expr + add`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OmmOffsetExpr {
    pub(crate) word: Option<OmmScalarWordSpec>,
    pub(crate) add: u64,
}

/// Pixel-stage (`Ps`) alpha texture lookup metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OmmPsMeta {
    /// Fixed descriptor table slots `(root_param, table_slot)` that feed `kill`/MRT0.a.
    pub(crate) kill_table_textures: Vec<(u8, u32)>,
    /// Direct or indirectly traced `ResourceHeap` texture slot candidates.
    pub(crate) heap_slot_sources: Vec<OmmPsSlotSource>,
    /// Structured SRV table hints ordered by relevance to alpha kill.
    pub(crate) kill_srv_tables: Vec<OmmPsSrvTableHint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OmmPsSlotSource {
    /// Compile-time fixed `ResourceDescriptorHeap[slot]`.
    FixedHeapSlot(u32),
    /// Heap slot stored directly in root constants / CBV / fixed-offset buffer dword.
    Word(OmmScalarWordSpec),
    /// Heap slot stored in a structured SRV at `field_byte_off`, indexed by `index * stride`.
    IndexedTableSrv {
        buf: OmmBufSource,
        record_stride: u32,
        field_byte_off: u32,
        index: OmmScalarWordSpec,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OmmPsSrvTableHint {
    pub(crate) root_param: u8,
    pub(crate) table_offset: u32,
    pub(crate) stride: u32,
    pub(crate) feeds_kill: bool,
    pub(crate) field_byte_offsets: Vec<u32>,
}

/// Decodes `stride_bytes` (`bits[3..8] & 0x3c`) and `byte_offset` (`bits[7..31] & 0x1ff_fffc`)
/// from one 32-bit console stream-header descriptor word.
#[inline]
pub(crate) fn decode_stream_header_word(word: u32) -> (u32, u64) {
    let stride = (word >> 3) & 0x3c;
    let offset = u64::from((word >> 7) & 0x1ff_fffc);
    (stride, offset)
}

/// Parses a DXBC container and returns [`OmmStageMeta`] for its primary stage.
pub(crate) fn analyze_container(container_bytes: &[u8]) -> OmmStageMeta {
    let Ok(c) = Container::parse(container_bytes) else {
        return OmmStageMeta::default();
    };
    let osg_texcoords = c
        .part(FourCC::OSG1)
        .map(|p| parse_osg_texcoords(p.data))
        .unwrap_or_default();
    let Some(part) = c.part(FourCC::DXIL).or_else(|| c.part(FourCC(*b"ACCC"))) else {
        return OmmStageMeta::default();
    };
    let Ok(programs) = native_programs(part.data) else {
        return OmmStageMeta::default();
    };
    analyze_programs(&programs, &osg_texcoords)
}

/// Analyzes decoded [`NativeProgram`]s into [`OmmStageMeta`].
pub(crate) fn analyze_programs(
    programs: &[NativeProgram],
    osg_texcoords: &HashMap<u32, u32>,
) -> OmmStageMeta {
    let resource_heap = programs
        .iter()
        .any(|p| p.layout.iter().any(|rp| rp.root == RootType::ResourceHeap));
    let mut meta = OmmStageMeta {
        resource_heap,
        geom: None,
        ps: None,
    };
    for np in programs {
        match np.stage {
            HwStage::Ms | HwStage::Vs if meta.geom.is_none() => {
                meta.geom = analyze_geom_program(np, osg_texcoords);
            }
            HwStage::Ps if meta.ps.is_none() => {
                meta.ps = analyze_ps_program(np);
            }
            _ => {}
        }
    }
    meta
}

/// Maps output signature row -> minimum `TEXCOORD` semantic index from an `OSG1` part.
fn parse_osg_texcoords(part: &[u8]) -> HashMap<u32, u32> {
    let rd_u32 = |off: usize| -> Option<u32> {
        part.get(off..off + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (Some(count), Some(base)) = (rd_u32(0), rd_u32(4)) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for i in 0..count.min(256) as usize {
        let off = base as usize + i * 32;
        let (Some(name_off), Some(sem_idx), Some(row)) =
            (rd_u32(off + 4), rd_u32(off + 8), rd_u32(off + 20))
        else {
            break;
        };
        let is_texcoord = part
            .get(name_off as usize..)
            .and_then(|tail| tail.split(|&b| b == 0).next())
            .is_some_and(|b| b.eq_ignore_ascii_case(b"TEXCOORD"));
        if is_texcoord {
            out.entry(row)
                .and_modify(|cur: &mut u32| *cur = (*cur).min(sem_idx))
                .or_insert(sem_idx);
        }
    }
    out
}

struct IrIndex<'a> {
    prog: &'a ir::Program,
    np: &'a NativeProgram,
    inst_by_val: HashMap<Value, (usize, usize)>,
    phi_by_val: HashMap<Value, Vec<Value>>,
    inputs: HashMap<Value, Reg>,
    uses: HashMap<Value, Vec<(usize, usize)>>,
    desc_map: HashMap<(usize, usize), &'a resource::Descriptor>,
    scalar_map: HashMap<(usize, usize), &'a resource::Address>,
    lds_sources: HashMap<u8, Vec<Value>>,
}

impl<'a> IrIndex<'a> {
    fn new(prog: &'a ir::Program, res: &'a resource::Resources, np: &'a NativeProgram) -> Self {
        let mut inst_by_val = HashMap::new();
        let mut phi_by_val = HashMap::new();
        let mut inputs = HashMap::new();
        let mut uses: HashMap<Value, Vec<(usize, usize)>> = HashMap::new();
        let mut lds_sources: HashMap<u8, Vec<Value>> = HashMap::new();

        for &(r, v) in &prog.inputs {
            inputs.insert(v, r);
        }
        for (b, blk) in prog.blocks.iter().enumerate() {
            for p in &blk.phis {
                phi_by_val.insert(p.value, p.args.clone());
            }
            for (i, inst) in blk.insts.iter().enumerate() {
                for &(_, wv) in &inst.writes {
                    inst_by_val.insert(wv, (b, i));
                }
                for &(_, rv) in &inst.reads {
                    uses.entry(rv).or_default().push((b, i));
                }
                if let Fields::Ds { data, offset0, .. } = &inst.fields
                    && inst.name().starts_with("ds_write")
                {
                    for d in data {
                        lds_sources
                            .entry(*offset0)
                            .or_default()
                            .extend(op_vals(inst, d));
                    }
                }
            }
        }
        Self {
            prog,
            np,
            inst_by_val,
            phi_by_val,
            inputs,
            uses,
            desc_map: res.descriptors.iter().map(|d| (d.site, d)).collect(),
            scalar_map: res.scalar.iter().map(|(s, a)| (*s, a)).collect(),
            lds_sources,
        }
    }

    fn trace_to_loads(&self, roots: &[Value]) -> HashSet<(usize, usize)> {
        self.trace_to_loads_inner(roots, false)
    }

    fn trace_to_loads_inner(&self, roots: &[Value], stop_on_smem: bool) -> HashSet<(usize, usize)> {
        let mut seen = HashSet::new();
        let mut q = VecDeque::new();
        let mut out = HashSet::new();
        for &r in roots {
            if seen.insert(r) {
                q.push_back(r);
            }
        }
        let mut steps = 0;
        while let Some(v) = q.pop_front() {
            if steps >= 512 {
                break;
            }
            steps += 1;
            if let Some(args) = self.phi_by_val.get(&v) {
                for &a in args {
                    if seen.insert(a) {
                        q.push_back(a);
                    }
                }
                continue;
            }
            let Some(&(b, i)) = self.inst_by_val.get(&v) else {
                continue;
            };
            let inst = &self.prog.blocks[b].insts[i];
            match &inst.fields {
                Fields::Buffer { .. } | Fields::Image { .. } => {
                    out.insert((b, i));
                }
                Fields::Smem { .. } if stop_on_smem && self.desc_map.contains_key(&(b, i)) => {
                    out.insert((b, i));
                }
                Fields::Ds { offset0, .. } if inst.name().starts_with("ds_read") => {
                    if let Some(vs) = self.lds_sources.get(offset0) {
                        for &lv in vs {
                            if seen.insert(lv) {
                                q.push_back(lv);
                            }
                        }
                    } else if self.lds_sources.len() <= 8 {
                        for vs in self.lds_sources.values() {
                            for &lv in vs {
                                if seen.insert(lv) {
                                    q.push_back(lv);
                                }
                            }
                        }
                    }
                }
                _ => {
                    for &(reg, rv) in &inst.reads {
                        if !matches!(reg, Reg::Scc) && reg != Reg::S(126) && reg != Reg::S(127)
                            && seen.insert(rv)
                        {
                            q.push_back(rv);
                        }
                    }
                }
            }
        }
        out
    }

    fn param_of(&self, reg: Reg) -> Option<(&RootParam, u32)> {
        let Reg::S(code) = reg else { return None };
        self.np.layout.iter().find_map(|p| {
            let first = self.np.stage.user_sgpr(p.user_data);
            let dword = u32::from(code).checked_sub(u32::from(first))?;
            (dword < p.sgprs).then_some((p, dword))
        })
    }

    /// Resolves a `resource::Source` without dynamic descriptor indexing into an [`OmmBufSource`].
    fn buf_source(&self, src: &resource::Source) -> Option<OmmBufSource> {
        match src {
            resource::Source::Built { address, .. } if address.dynamic.is_none() => {
                let rp = self.np.layout.get(address.param)?;
                match rp.root {
                    RootType::Descriptor => Some(OmmBufSource::RootView { slot: rp.slot }),
                    _ => None,
                }
            }
            resource::Source::Loaded { load, first } => {
                let addr = self.scalar_map.get(load)?;
                if addr.dynamic.is_some() {
                    return None;
                }
                let rp = self.np.layout.get(addr.param)?;
                let abs_byte = addr
                    .offset
                    .saturating_add(u32::from(*first).saturating_mul(4));
                match rp.root {
                    RootType::ResourceHeap => Some(OmmBufSource::HeapFixed(abs_byte / 32)),
                    RootType::Table => Some(OmmBufSource::TableFixed {
                        root_param: rp.slot,
                        byte_off: abs_byte,
                    }),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Extracts `(root_srv_slot, hdr_byte_offset)` if `val` derives from shifting
    /// (`>> 3` stride or `>> 7` offset) a word loaded from `Root::View(slot)`.
    fn trace_stream_header(&self, root: Value) -> Option<(u8, u32)> {
        let mut seen = HashSet::new();
        let mut q = VecDeque::new();
        seen.insert(root);
        q.push_back((root, 0u8));
        while let Some((v, depth)) = q.pop_front() {
            if depth > 8 {
                continue;
            }
            if let Some(args) = self.phi_by_val.get(&v) {
                for &a in args {
                    if seen.insert(a) {
                        q.push_back((a, depth + 1));
                    }
                }
                continue;
            }
            let Some(&(b, i)) = self.inst_by_val.get(&v) else {
                continue;
            };
            let inst = &self.prog.blocks[b].insts[i];
            if let Fields::Sop { src, .. } = &inst.fields
                && inst.name() == "s_lshr_b32"
                && src.len() >= 2
                && matches!(const_operand(&src[1]), Some(3 | 7))
            {
                for word_val in op_vals(inst, &src[0]) {
                    if let Some(found) = self.trace_descriptor_scalar_dword(word_val, 0) {
                        return Some(found);
                    }
                }
            }
            if let Fields::Valu(val) = &inst.fields
                && matches!(inst.name(), "v_lshrrev_b32" | "v_lshr_b32")
                && val.src.len() >= 2
                && matches!(const_operand(&val.src[0]), Some(3 | 7))
            {
                for word_val in op_vals(inst, &val.src[1]) {
                    if let Some(found) = self.trace_descriptor_scalar_dword(word_val, 0) {
                        return Some(found);
                    }
                }
            }
            match &inst.fields {
                Fields::Valu(_) | Fields::Sop { .. } => {
                    for &(reg, rv) in &inst.reads {
                        if !matches!(reg, Reg::Scc) && reg != Reg::S(126) && reg != Reg::S(127)
                            && seen.insert(rv)
                        {
                            q.push_back((rv, depth + 1));
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn trace_descriptor_scalar_dword(&self, v: Value, depth: u8) -> Option<(u8, u32)> {
        if depth > 4 {
            return None;
        }
        if let Some(args) = self.phi_by_val.get(&v) {
            for &a in args {
                if let Some(found) = self.trace_descriptor_scalar_dword(a, depth + 1) {
                    return Some(found);
                }
            }
            return None;
        }
        let &(b, i) = self.inst_by_val.get(&v)?;
        let inst = &self.prog.blocks[b].insts[i];
        match &inst.fields {
            Fields::Smem { offset, .. } => {
                let write_idx = inst.writes.iter().position(|&(_, wv)| wv == v).unwrap_or(0) as u32;
                if let Some(addr) = self.scalar_map.get(&(b, i)) {
                    if addr.dynamic.is_some() {
                        return None;
                    }
                    let rp = self.np.layout.get(addr.param)?;
                    if rp.root != RootType::Descriptor {
                        return None;
                    }
                    return Some((rp.slot, addr.offset.saturating_add(write_idx * 4)));
                }
                // A scalar buffer load (`s_buffer_load_*`) through a descriptor the
                // program built from the root descriptor's address: the header
                // word sits at the load's immediate offset in that buffer.
                let desc = self.desc_map.get(&(b, i))?;
                let resource::Source::Built { address, .. } = &desc.source else {
                    return None;
                };
                if address.dynamic.is_some() {
                    return None;
                }
                let rp = self.np.layout.get(address.param)?;
                if rp.root != RootType::Descriptor {
                    return None;
                }
                let imm = u32::try_from(*offset).ok()?;
                Some((rp.slot, address.offset.saturating_add(imm).saturating_add(write_idx * 4)))
            }
            Fields::Sop { .. } if inst.name().starts_with("s_mov") => {
                for &(_, rv) in &inst.reads {
                    if let Some(found) = self.trace_descriptor_scalar_dword(rv, depth + 1) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Traces whether `val` feeds an `f16 -> f32` unpack (`v_cvt_f32_f16`).
    fn feeds_f16_unpack(&self, writes: &[(Reg, Value)]) -> bool {
        let mut seen = HashSet::new();
        let mut q = VecDeque::new();
        for &(_, v) in writes {
            if seen.insert(v) {
                q.push_back((v, 0u8));
            }
        }
        while let Some((v, depth)) = q.pop_front() {
            if depth >= 4 {
                continue;
            }
            let Some(users) = self.uses.get(&v) else {
                continue;
            };
            for &(ub, ui) in users {
                let uinst = &self.prog.blocks[ub].insts[ui];
                let name = uinst.name();
                if name.contains("cvt_f32_f16") || name.contains("cvt_pk") {
                    return true;
                }
                if name.starts_with("v_mov")
                    || name.starts_with("v_lshr")
                    || name.starts_with("v_and")
                    || name.starts_with("v_bfe")
                {
                    for &(_, wv) in &uinst.writes {
                        if seen.insert(wv) {
                            q.push_back((wv, depth + 1));
                        }
                    }
                }
            }
        }
        false
    }

    /// Traces a uniform scalar word read (Constant, RootConstant, Buffer/CBV dword) plus optional `(<< shift) & mask`.
    fn trace_scalar_word(&self, root: Value, depth: u8) -> Option<OmmScalarWordSpec> {
        if depth > 6 {
            return None;
        }
        if let Some(reg) = self.inputs.get(&root) {
            let (rp, dword) = self.param_of(*reg)?;
            if rp.root == RootType::Constants {
                return Some(OmmScalarWordSpec {
                    src: OmmWordLoc::RootConstant { slot: rp.slot, dword },
                    shift: 0,
                    mask: u32::MAX,
                });
            }
            return None;
        }
        if let Some(args) = self.phi_by_val.get(&root) {
            for &a in args {
                if let Some(found) = self.trace_scalar_word(a, depth + 1) {
                    return Some(found);
                }
            }
            return None;
        }
        let &(b, i) = self.inst_by_val.get(&root)?;
        let inst = &self.prog.blocks[b].insts[i];
        let write_idx = inst.writes.iter().position(|&(_, wv)| wv == root).unwrap_or(0) as u32;
        match &inst.fields {
            Fields::Smem { offset, .. } => {
                let desc = self.desc_map.get(&(b, i))?;
                let buf = self.buf_source(&desc.source)?;
                let byte_off = u32::try_from(*offset).ok()?.saturating_add(write_idx * 4);
                Some(OmmScalarWordSpec {
                    src: OmmWordLoc::BufferDword { buf, byte_off },
                    shift: 0,
                    mask: u32::MAX,
                })
            }
            Fields::Sop { src, .. } => match inst.name() {
                "s_mov_b32" => op_vals(inst, src.first()?)
                    .first()
                    .and_then(|&v| self.trace_scalar_word(v, depth + 1)),
                "s_lshl_b32" if src.len() >= 2 => {
                    let shift = const_operand(&src[1])?;
                    let inner = self.trace_scalar_word(*op_vals(inst, &src[0]).first()?, depth + 1)?;
                    apply_scalar_shift(inner, shift)
                }
                "s_and_b32" if src.len() >= 2 => {
                    let (mask, inner_op) = split_const_pair(&src[0], &src[1])?;
                    let inner = self.trace_scalar_word(*op_vals(inst, inner_op).first()?, depth + 1)?;
                    Some(OmmScalarWordSpec {
                        mask: inner.mask & mask,
                        ..inner
                    })
                }
                _ => None,
            },
            Fields::Valu(val) => match inst.name() {
                "v_readfirstlane_b32" | "v_mov_b32" => op_vals(inst, val.src.first()?)
                    .first()
                    .and_then(|&v| self.trace_scalar_word(v, depth + 1)),
                "v_lshlrev_b32" if val.src.len() >= 2 => {
                    let shift = const_operand(&val.src[0])?;
                    let inner = self.trace_scalar_word(*op_vals(inst, &val.src[1]).first()?, depth + 1)?;
                    apply_scalar_shift(inner, shift)
                }
                "v_and_b32" if val.src.len() >= 2 => {
                    let (mask, inner_op) = split_const_pair(&val.src[0], &val.src[1])?;
                    let inner = self.trace_scalar_word(*op_vals(inst, inner_op).first()?, depth + 1)?;
                    Some(OmmScalarWordSpec {
                        mask: inner.mask & mask,
                        ..inner
                    })
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Traces the uniform byte offset `(word << shift) & mask + add` in a `buffer_load_dwordx3` address.
    fn trace_skinned_offset(&self, addr_val: Value) -> Option<OmmOffsetExpr> {
        let mut seen = HashSet::new();
        let mut q = VecDeque::new();
        seen.insert(addr_val);
        q.push_back((addr_val, 0u8));

        let mut const_add: u64 = 0;
        let mut word: Option<OmmScalarWordSpec> = None;

        while let Some((v, depth)) = q.pop_front() {
            if depth > 6 {
                continue;
            }
            if let Some(w) = self.trace_scalar_word(v, 0) {
                word = Some(w);
                continue;
            }
            let Some(&(b, i)) = self.inst_by_val.get(&v) else {
                continue;
            };
            let inst = &self.prog.blocks[b].insts[i];
            let name = inst.name();
            match &inst.fields {
                Fields::Valu(val)
                    if matches!(name, "v_add_nc_u32" | "v_add_u32" | "v_add3_u32" | "v_mov_b32") =>
                {
                    for op in &val.src {
                        if let Some(c) = const_operand(op) {
                            const_add = const_add.saturating_add(u64::from(c));
                        } else {
                            for ov in op_vals(inst, op) {
                                if seen.insert(ov) {
                                    q.push_back((ov, depth + 1));
                                }
                            }
                        }
                    }
                }
                Fields::Sop { src, .. } if matches!(name, "s_add_i32" | "s_add_u32" | "s_mov_b32") => {
                    for op in src {
                        if let Some(c) = const_operand(op) {
                            const_add = const_add.saturating_add(u64::from(c));
                        } else {
                            for ov in op_vals(inst, op) {
                                if seen.insert(ov) {
                                    q.push_back((ov, depth + 1));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if word.is_some() || const_add > 0 {
            Some(OmmOffsetExpr {
                word,
                add: const_add,
            })
        } else {
            None
        }
    }
}

fn analyze_geom_program(
    np: &NativeProgram,
    osg_texcoords: &HashMap<u32, u32>,
) -> Option<OmmGeomMeta> {
    let prog = ir::build(&np.code, np.wave64, np.vgprs).ok()?;
    let lanes = structure::structure(&prog).ok();
    let res = resource::track(&prog, &np.layout, np.stage, lanes.as_ref()).ok()?;
    let idx = IrIndex::new(&prog, &res, np);

    let mut pos_roots = Vec::new();
    let mut texcoord_roots: Vec<(u32, Value)> = Vec::new();

    for blk in &prog.blocks {
        for inst in &blk.insts {
            if let Fields::Exp { target, src, .. } = &inst.fields {
                if *target == 12 {
                    for op in src.iter().flatten() {
                        pos_roots.extend(op_vals(inst, op));
                    }
                } else if *target >= 32 {
                    let param = i32::from(*target) - 32;
                    let row = match &np.io {
                        StageIo::Ms(m) => m.outputs.iter().find(|o| i32::from(o.param) == param).map(|o| u32::from(o.row)),
                        StageIo::Vs { outputs, .. } => outputs.iter().find(|o| i32::from(o.param) == param).map(|o| u32::from(o.row)),
                        _ => None,
                    };
                    let tc_idx = row
                        .and_then(|r| osg_texcoords.get(&r).copied())
                        .unwrap_or(param as u32);
                    for op in src.iter().flatten() {
                        for v in op_vals(inst, op) {
                            texcoord_roots.push((tc_idx, v));
                        }
                    }
                }
            }
        }
    }

    let pos_loads = idx.trace_to_loads(&pos_roots);
    let mut texcoord_loads: HashMap<(usize, usize), u32> = HashMap::new();
    for &(tc_idx, v) in &texcoord_roots {
        for site in idx.trace_to_loads(&[v]) {
            texcoord_loads
                .entry(site)
                .and_modify(|cur| *cur = (*cur).min(tc_idx))
                .or_insert(tc_idx);
        }
    }

    #[derive(Default)]
    struct HeaderSlotAcc {
        is_pos: bool,
        pos_elem_offset: u32,
        uv_offset: u32,
        fmt_4b: Option<UvFormat>,
        fmt_8b: Option<UvFormat>,
        feeds_texcoord: bool,
        min_texcoord: u32,
    }

    let mut headers_by_key: BTreeMap<(u8, u32), HeaderSlotAcc> = BTreeMap::new();
    let mut skinned_positions: Vec<OmmSkinnedPosSpec> = Vec::new();

    for (b, blk) in prog.blocks.iter().enumerate() {
        for (i, inst) in blk.insts.iter().enumerate() {
            let Fields::Buffer {
                addr,
                offset,
                format,
                ..
            } = &inst.fields
            else {
                continue;
            };
            let name = inst.name();
            if name.contains("store") || name.contains("atomic") {
                continue;
            }
            let Some(desc) = idx.desc_map.get(&(b, i)) else {
                continue;
            };
            let a_vals = op_vals(inst, addr);

            if let resource::Source::Built { address, .. } = &desc.source
                && idx.np.layout.get(address.param).is_some_and(|rp| rp.root == RootType::Descriptor)
            {
                let Some(root_slot) = idx.np.layout.get(address.param).map(|rp| rp.slot) else {
                    continue;
                };
                let Some((hdr_slot, hdr_byte)) = a_vals.iter().find_map(|&av| idx.trace_stream_header(av)) else {
                    continue;
                };
                if hdr_slot != root_slot {
                    continue;
                }
                let entry = headers_by_key.entry((hdr_slot, hdr_byte)).or_insert_with(|| HeaderSlotAcc {
                    min_texcoord: u32::MAX,
                    ..Default::default()
                });
                let feeds_pos = pos_loads.contains(&(b, i));
                if feeds_pos
                    && *offset == 0
                    && (name.contains("dwordx3") || name.contains("dwordx2") || name.contains("dword"))
                {
                    entry.is_pos = true;
                    entry.pos_elem_offset = u32::from(*offset);
                } else if hdr_byte == 0 && !entry.is_pos && *offset == 0 {
                    entry.is_pos = true;
                }

                let tc = texcoord_loads.get(&(b, i)).copied();
                if let Some(tc_idx) = tc {
                    entry.feeds_texcoord = true;
                    entry.min_texcoord = entry.min_texcoord.min(tc_idx);
                }

                // Determine UV element encoding.
                let off_u32 = u32::from(*offset);
                match (name, *format) {
                    (n, Some(24)) if n.contains("format_xy") && !n.contains("xyz") && !n.contains("xyzw") => {
                        entry.fmt_4b = Some(UvFormat::I16Snorm2);
                        entry.uv_offset = off_u32;
                    }
                    (n, Some(23)) if n.contains("format_xy") && !n.contains("xyz") && !n.contains("xyzw") => {
                        entry.fmt_4b = Some(UvFormat::U16Unorm2);
                        entry.uv_offset = off_u32;
                    }
                    (n, Some(29)) if n.contains("format_xy") && !n.contains("xyz") && !n.contains("xyzw") => {
                        entry.fmt_4b = Some(UvFormat::F16x2);
                        entry.uv_offset = off_u32;
                    }
                    (n, Some(62)) if n.contains("format_xy") && !n.contains("xyz") && !n.contains("xyzw") => {
                        entry.fmt_8b = Some(UvFormat::F32x2);
                        entry.uv_offset = off_u32;
                    }
                    (n, None) if n.contains("dwordx2") && !(hdr_byte == 0 && feeds_pos && tc.is_none()) => {
                        if idx.feeds_f16_unpack(&inst.writes) {
                            entry.fmt_4b = Some(UvFormat::F16x2);
                            entry.fmt_8b = entry.fmt_8b.or(Some(UvFormat::F16x2));
                        } else {
                            entry.fmt_8b = Some(UvFormat::F32x2);
                        }
                        entry.uv_offset = off_u32;
                    }
                    (n, None) if n.ends_with("dword") && !(hdr_byte == 0 && feeds_pos) && idx.feeds_f16_unpack(&inst.writes) => {
                        entry.fmt_4b = Some(UvFormat::F16x2);
                        entry.uv_offset = off_u32;
                    }
                    _ => {}
                }
                continue;
            }

            // Detect compute-skinned float3 position loads (`vfmt=6 stride=12`).
            if name.contains("dwordx3")
                && *offset == 0
                && (pos_loads.is_empty() || pos_loads.contains(&(b, i)))
                && let Some(buf) = idx.buf_source(&desc.source)
                && let Some(off_expr) = a_vals.iter().find_map(|&av| idx.trace_skinned_offset(av))
                && off_expr.word.is_some()
            {
                let spec = OmmSkinnedPosSpec {
                    buf,
                    offset: Some(off_expr),
                };
                if !skinned_positions.contains(&spec) {
                    skinned_positions.push(spec);
                }
            }
        }
    }

    let mut by_slot: BTreeMap<u8, (Option<(u32, u32)>, Vec<OmmHeaderUvSpec>)> = BTreeMap::new();
    for ((slot, hdr_byte), acc) in headers_by_key {
        let slot_acc = by_slot.entry(slot).or_insert_with(|| (None, Vec::new()));
        if acc.is_pos {
            let prefer = match slot_acc.0 {
                None => true,
                Some((cur, _)) => hdr_byte == 0 || (cur != 0 && hdr_byte < cur),
            };
            if prefer {
                slot_acc.0 = Some((hdr_byte, acc.pos_elem_offset));
            }
        }
        if acc.fmt_4b.is_some() || acc.fmt_8b.is_some() {
            slot_acc.1.push(OmmHeaderUvSpec {
                hdr_byte,
                uv_offset: acc.uv_offset,
                fmt_4b: acc.fmt_4b,
                fmt_8b: acc.fmt_8b,
                feeds_texcoord: acc.feeds_texcoord,
                min_texcoord: acc.min_texcoord,
            });
        }
    }

    let mut stream_headers = Vec::new();
    for (root_srv_slot, (pos, mut uvs)) in by_slot {
        let pos_hdr_byte = pos.map(|(b, _)| b);
        let pos_elem_offset = pos.map_or(0, |(_, e)| e);
        uvs.sort_by_key(|u| {
            (
                Some(u.hdr_byte) == pos_hdr_byte,
                !u.feeds_texcoord,
                u.min_texcoord,
                u.hdr_byte,
            )
        });
        if pos_hdr_byte.is_some() || !uvs.is_empty() {
            stream_headers.push(OmmStreamHeaderSpec {
                root_srv_slot,
                pos_hdr_byte,
                pos_elem_offset,
                uv_streams: uvs,
            });
        }
    }

    (!stream_headers.is_empty() || !skinned_positions.is_empty()).then_some(OmmGeomMeta {
        stream_headers,
        skinned_positions,
    })
}

fn analyze_ps_program(np: &NativeProgram) -> Option<OmmPsMeta> {
    let prog = ir::build(&np.code, np.wave64, np.vgprs).ok()?;
    let lanes = structure::structure(&prog).ok();
    let res = resource::track(&prog, &np.layout, np.stage, lanes.as_ref()).ok()?;
    let idx = IrIndex::new(&prog, &res, np);

    let mut loop_blocks = vec![false; prog.blocks.len()];
    for (b, blk) in prog.blocks.iter().enumerate() {
        for succ in blk.exit.successors() {
            if succ <= b {
                for in_loop in &mut loop_blocks[succ..=b] {
                    *in_loop = true;
                }
            }
        }
    }

    let mut kill_roots = Vec::new();
    let mut a2c_roots = Vec::new();
    let mut exec_mask_roots = Vec::new();
    for (b, blk) in prog.blocks.iter().enumerate() {
        for inst in &blk.insts {
            let name = inst.name();
            // Bug 1: don't miss alpha-kill patterns. GFX10 kills are
            // `v_cmpx*` masking EXEC, `s_kill`, `s_setkill`, or explicit
            // `discard`-style kill; trace every read of those instructions
            // back to their source loads so `kill_loads` finds kill textures.
            if name.contains("cmpx") || name == "s_kill" || name.starts_with("s_setkill") || name.contains("kill") {
                for &(reg, rv) in &inst.reads {
                    if !matches!(reg, Reg::Scc) && reg != Reg::S(126) && reg != Reg::S(127) {
                        kill_roots.push(rv);
                    }
                }
            } else if !loop_blocks[b]
                && matches!(name, "s_andn2_b64" | "s_and_b64" | "s_andn2_b32" | "s_and_b32")
                && inst.writes.iter().any(|&(reg, _)| reg == Reg::S(126) || reg == Reg::S(127))
                && inst.reads.iter().any(|&(reg, _)| reg == Reg::S(126) || reg == Reg::S(127))
            {
                let from_vcmp = inst.reads.iter().any(|&(reg, rv)| {
                    !matches!(reg, Reg::Scc)
                        && reg != Reg::S(126)
                        && reg != Reg::S(127)
                        && idx.inst_by_val.get(&rv).is_some_and(|&(vb, vi)| {
                            prog.blocks[vb].insts[vi].name().starts_with("v_cmp_")
                        })
                });
                if from_vcmp {
                    for &(reg, rv) in &inst.reads {
                        if !matches!(reg, Reg::Scc) && reg != Reg::S(126) && reg != Reg::S(127) {
                            exec_mask_roots.push(rv);
                        }
                    }
                }
            } else if let Fields::Exp { target: 0, src, .. } = &inst.fields
                && let Some(op) = src.get(3).and_then(|o| o.as_ref())
            {
                a2c_roots.extend(op_vals(inst, op));
            }
        }
    }

    let kill_loads = {
        let k = idx.trace_to_loads(&kill_roots);
        if !k.is_empty() {
            k
        } else {
            let a = idx.trace_to_loads(&a2c_roots);
            if !a.is_empty() {
                a
            } else {
                idx.trace_to_loads(&exec_mask_roots)
            }
        }
    };

    let mut kill_table_textures = Vec::new();
    let mut heap_slot_sources = Vec::new();
    let mut srv_hints: BTreeMap<(u8, u32), (u32, bool, Vec<u32>)> = BTreeMap::new();

    for u in &np.used {
        if u.root == RootType::Table && u.kind == larp_shader::ResourceType::Srv {
            srv_hints
                .entry((u.slot, u.table_offset_dwords / 8))
                .or_insert((u.stride, false, Vec::new()));
        }
    }

    let allow_fallback_pass1 =
        kill_roots.is_empty() && a2c_roots.is_empty() && exec_mask_roots.is_empty();
    let mut visited_imgs = HashSet::new();
    for (pass, only_kill) in [(0, true), (1, false)] {
        if pass == 1 && (!kill_loads.is_empty() || !allow_fallback_pass1) {
            break;
        }
        for (b, blk) in prog.blocks.iter().enumerate() {
            for (i, inst) in blk.insts.iter().enumerate() {
                let Fields::Image { rsrc, dim, .. } = &inst.fields else {
                    continue;
                };
                if only_kill && !kill_loads.contains(&(b, i)) {
                    continue;
                }
                if !only_kill && *dim != 1 {
                    continue;
                }
                if !visited_imgs.insert((b, i)) {
                    continue;
                }
                for rv in op_vals(inst, rsrc) {
                    for (sb, si) in collect_rsrc_scalar_loads(&idx, rv) {
                        let Some(s_addr) = idx.scalar_map.get(&(sb, si)) else {
                            continue;
                        };
                        let Some(rp) = np.layout.get(s_addr.param) else {
                            continue;
                        };
                        match rp.root {
                            RootType::Table if s_addr.dynamic.is_none() => {
                                let tbl_off = (s_addr.offset / 4) / 8;
                                let pair = (rp.slot, tbl_off);
                                if !kill_table_textures.contains(&pair) {
                                    kill_table_textures.push(pair);
                                }
                            }
                            RootType::ResourceHeap => {
                                if let Some(dyn_val) = s_addr.dynamic {
                                    collect_ps_dyn_sources(&idx, dyn_val, &mut heap_slot_sources, &mut srv_hints);
                                } else {
                                    let slot = s_addr.offset / 32;
                                    let src = OmmPsSlotSource::FixedHeapSlot(slot);
                                    if !heap_slot_sources.contains(&src) {
                                        heap_slot_sources.push(src);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    let mut kill_srv_tables: Vec<OmmPsSrvTableHint> = srv_hints
        .into_iter()
        .map(|((root_param, table_offset), (stride, feeds_kill, field_byte_offsets))| {
            OmmPsSrvTableHint {
                root_param,
                table_offset,
                stride,
                feeds_kill,
                field_byte_offsets,
            }
        })
        .collect();
    kill_srv_tables.sort_by_key(|h| (!h.feeds_kill, h.root_param == 0, h.stride <= 1, h.root_param, h.table_offset));

    Some(OmmPsMeta {
        kill_table_textures,
        heap_slot_sources,
        kill_srv_tables,
    })
}

fn collect_rsrc_scalar_loads(idx: &IrIndex<'_>, root: Value) -> Vec<(usize, usize)> {
    let mut seen = HashSet::new();
    let mut q = VecDeque::new();
    let mut out = Vec::new();
    seen.insert(root);
    q.push_back((root, 0u8));
    while let Some((v, depth)) = q.pop_front() {
        if depth > 4 {
            continue;
        }
        if let Some(args) = idx.phi_by_val.get(&v) {
            for &a in args {
                if seen.insert(a) {
                    q.push_back((a, depth + 1));
                }
            }
            continue;
        }
        let Some(&(b, i)) = idx.inst_by_val.get(&v) else {
            continue;
        };
        if idx.scalar_map.contains_key(&(b, i)) {
            out.push((b, i));
            continue;
        }
        let inst = &idx.prog.blocks[b].insts[i];
        if inst.name().starts_with("s_mov") {
            for &(_, rv) in &inst.reads {
                if seen.insert(rv) {
                    q.push_back((rv, depth + 1));
                }
            }
        }
    }
    out
}

fn apply_scalar_shift(inner: OmmScalarWordSpec, shift: u32) -> Option<OmmScalarWordSpec> {
    let s = u8::try_from(shift).ok()?;
    let total = inner.shift.checked_add(s)?;
    if total >= 32 {
        return None;
    }
    let mask = if inner.mask == u32::MAX {
        u32::MAX
    } else {
        inner.mask.wrapping_shl(shift)
    };
    Some(OmmScalarWordSpec {
        shift: total,
        mask,
        ..inner
    })
}

fn collect_ps_dyn_sources(
    idx: &IrIndex<'_>,
    dyn_val: Value,
    out: &mut Vec<OmmPsSlotSource>,
    srv_hints: &mut BTreeMap<(u8, u32), (u32, bool, Vec<u32>)>,
) {
    if let Some(mut w) = idx.trace_scalar_word(dyn_val, 0)
        && w.shift >= 5
    {
        // `ResourceHeap` descriptor byte offsets multiply the slot index by 32 (`<< 5`);
        // undo that stride so `read_omm_scalar_word` returns the heap slot index.
        w.shift -= 5;
        if w.mask != u32::MAX {
            w.mask >>= 5;
        }
        if let OmmWordLoc::BufferDword {
            buf: OmmBufSource::TableFixed { root_param, byte_off },
            byte_off: field_off,
        } = w.src
        {
            let tbl_off = byte_off / 32;
            let stride = idx
                .np
                .used
                .iter()
                .find(|u| u.root == RootType::Table && u.slot == root_param && u.table_offset_dwords / 8 == tbl_off)
                .map_or(0, |u| u.stride);
            let hint = srv_hints
                .entry((root_param, tbl_off))
                .or_insert((stride, true, Vec::new()));
            hint.1 = true;
            if !hint.2.contains(&field_off) {
                hint.2.push(field_off);
            }
        }
        let item = OmmPsSlotSource::Word(w);
        if !out.contains(&item) {
            out.push(item);
        }
    }
    for (lb, li) in idx.trace_to_loads_inner(&[dyn_val], true) {
        let inst = &idx.prog.blocks[lb].insts[li];
        let (addr_vals, off_i32) = match &inst.fields {
            Fields::Buffer { addr, offset, .. } => (op_vals(inst, addr), i32::from(*offset)),
            Fields::Smem { soffset, offset, .. } => (op_vals(inst, soffset), *offset),
            _ => continue,
        };
        let Some(desc) = idx.desc_map.get(&(lb, li)) else {
            continue;
        };
        if let resource::Source::Loaded { load, first } = desc.source
            && let Some(s_addr) = idx.scalar_map.get(&load)
            && s_addr.dynamic.is_none()
            && let Some(rp) = idx.np.layout.get(s_addr.param)
            && rp.root == RootType::Table
        {
            let tbl_off = ((s_addr.offset / 4) + u32::from(first)) / 8;
            let stride = idx
                .np
                .used
                .iter()
                .find(|u| u.root == RootType::Table && u.slot == rp.slot && u.table_offset_dwords / 8 == tbl_off)
                .map_or(0, |u| u.stride);
            let hint = srv_hints
                .entry((rp.slot, tbl_off))
                .or_insert((stride, true, Vec::new()));
            hint.1 = true;
            if let Ok(base_off_u32) = u32::try_from(off_i32) {
                let traced = addr_vals
                    .into_iter()
                    .find_map(|av| trace_table_record_index(idx, av, stride, 0));
                let total_off = traced
                    .as_ref()
                    .map_or(base_off_u32, |&(_, extra)| base_off_u32.saturating_add(extra));
                if !hint.2.contains(&total_off) {
                    hint.2.push(total_off);
                }
                if stride >= 4
                    && let Some(buf) = idx.buf_source(&desc.source)
                    && let Some((index_word, _)) = traced
                {
                    let item = OmmPsSlotSource::IndexedTableSrv {
                        buf,
                        record_stride: stride,
                        field_byte_off: total_off,
                        index: index_word,
                    };
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
            }
        }
    }
}

fn trace_table_record_index(
    idx: &IrIndex<'_>,
    addr_val: Value,
    stride: u32,
    depth: u8,
) -> Option<(OmmScalarWordSpec, u32)> {
    if depth > 4 || stride < 4 {
        return None;
    }
    if let Some(w) = idx.trace_scalar_word(addr_val, 0)
        && stride.is_power_of_two()
        && w.shift as u32 == stride.trailing_zeros()
    {
        let mask = if w.mask == u32::MAX {
            u32::MAX
        } else {
            w.mask >> w.shift
        };
        return Some((OmmScalarWordSpec { shift: 0, mask, ..w }, 0));
    }
    let &(b, i) = idx.inst_by_val.get(&addr_val)?;
    let inst = &idx.prog.blocks[b].insts[i];
    let name = inst.name();
    let mul_match = |ops: &[Operand]| -> Option<(OmmScalarWordSpec, u32)> {
        let (factor, var_op) = split_const_pair(&ops[0], &ops[1])?;
        if factor == stride {
            op_vals(inst, var_op)
                .into_iter()
                .find_map(|v| idx.trace_scalar_word(v, 0))
                .map(|w| (w, 0))
        } else {
            None
        }
    };
    match &inst.fields {
        Fields::Valu(val) if (name == "v_mul_lo_u32" || name == "v_mul_u32_u24") && val.src.len() >= 2 => {
            mul_match(&val.src[..2])
        }
        Fields::Sop { src, .. } if name == "s_mul_i32" && src.len() >= 2 => mul_match(&src[..2]),
        Fields::Valu(val)
            if (name == "v_mad_u32_u24" || name == "v_mad_i32_i24") && val.src.len() >= 3 =>
        {
            let add_const = const_operand(&val.src[2])?;
            let (w, _) = mul_match(&val.src[..2])?;
            Some((w, add_const))
        }
        Fields::Valu(val) if matches!(name, "v_add_nc_u32" | "v_add_u32" | "v_mov_b32") => {
            let mut add = 0u32;
            let mut inner = None;
            for op in &val.src {
                if let Some(c) = const_operand(op) {
                    add = add.saturating_add(c);
                } else if let Some(v) = op_vals(inst, op).into_iter().next() {
                    inner = Some(v);
                }
            }
            let (w, extra) = trace_table_record_index(idx, inner?, stride, depth + 1)?;
            Some((w, extra.saturating_add(add)))
        }
        Fields::Sop { src, .. } if matches!(name, "s_add_u32" | "s_add_i32" | "s_mov_b32") => {
            let mut add = 0u32;
            let mut inner = None;
            for op in src {
                if let Some(c) = const_operand(op) {
                    add = add.saturating_add(c);
                } else if let Some(v) = op_vals(inst, op).into_iter().next() {
                    inner = Some(v);
                }
            }
            let (w, extra) = trace_table_record_index(idx, inner?, stride, depth + 1)?;
            Some((w, extra.saturating_add(add)))
        }
        _ => None,
    }
}

fn op_vals(inst: &Inst, op: &Operand) -> Vec<Value> {
    let mut out = Vec::new();
    match *op {
        Operand::Vector { reg, dwords } => {
            for k in 0..dwords {
                if let Some(v) = inst.read(Reg::V(reg + k)) {
                    out.push(v);
                }
            }
        }
        Operand::Scalar { code, dwords } if code < 128 => {
            for k in 0..dwords {
                if let Some(v) = inst.read(Reg::S(code + k)) {
                    out.push(v);
                }
            }
        }
        _ => {}
    }
    out
}

fn split_const_pair<'a>(a: &'a Operand, b: &'a Operand) -> Option<(u32, &'a Operand)> {
    const_operand(a)
        .map(|c| (c, b))
        .or_else(|| const_operand(b).map(|c| (c, a)))
}

fn const_operand(op: &Operand) -> Option<u32> {
    match *op {
        Operand::Const(c) => match c {
            128..=192 => Some(u32::from(c - 128)),
            193..=208 => Some((-(i32::from(c) - 192)) as u32),
            _ => None,
        },
        Operand::Literal(l) => Some(l),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_stream_header_word_extracts_stride_and_offset() {
        // stride = 8 (1 << 3 -> bitfield value 2 << 4? i.e. 8 << 3 = 64), offset = 0x100 (0x100 << 7 = 0x8000)
        let word_static = (8 << 3) | (0x100 << 7);
        assert_eq!(decode_stream_header_word(word_static), (8, 0x100));

        // 4-byte SNORM16x2 UV stream at offset 0x2400
        let word_uv = (4 << 3) | (0x2400 << 7);
        assert_eq!(decode_stream_header_word(word_uv), (4, 0x2400));

        // Mask upper bits and low non-dword offset bits cleanly
        let noisy = 0xFFFF_FFFF;
        assert_eq!(decode_stream_header_word(noisy), (60, 0x01ff_fffc));
    }

    #[test]
    fn parse_osg_texcoords_maps_row_to_lowest_texcoord_index() {
        // Minimal OSG1 header: count=2, base=8; two 32-byte entries + strings.
        let mut part = Vec::new();
        part.extend_from_slice(&2u32.to_le_bytes());
        part.extend_from_slice(&8u32.to_le_bytes());
        let name_pos_off = 8 + 64u32;
        let name_tc_off = name_pos_off + 12;
        // Entry 0: SV_Position0 at row 0
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(&name_pos_off.to_le_bytes());
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(&1u32.to_le_bytes());
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(&0x0fu32.to_le_bytes());
        part.extend_from_slice(&0u32.to_le_bytes());
        // Entry 1: TEXCOORD4 at row 5
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(&name_tc_off.to_le_bytes());
        part.extend_from_slice(&4u32.to_le_bytes());
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(&5u32.to_le_bytes());
        part.extend_from_slice(&0x0fu32.to_le_bytes());
        part.extend_from_slice(&0u32.to_le_bytes());
        part.extend_from_slice(b"SV_Position\0");
        part.extend_from_slice(b"TEXCOORD\0");

        let map = parse_osg_texcoords(&part);
        assert_eq!(map.get(&5), Some(&4));
        assert_eq!(map.get(&0), None);
    }

    #[test]
    fn analyze_programs_detects_resource_heap_from_layout_even_when_used_is_empty() {
        let ps = NativeProgram {
            stage: HwStage::Ps,
            wave64: true,
            vgprs: 4,
            layout: vec![RootParam {
                root: RootType::ResourceHeap,
                table_offset_dwords: 0,
                sgprs: 0,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            postfx: Vec::new(),
            io: StageIo::None,
            code: Vec::new(),
        };
        let meta = analyze_programs(&[ps], &HashMap::new());
        assert!(meta.resource_heap);
    }

    #[test]
    fn analyze_programs_unshifts_resource_heap_descriptor_stride_from_root_constant() {
        // For HwStage::Ps user_sgpr(i) == i:
        // s14 = Constants(slot=4), s16 = sampler Table, s18 = ResourceHeap.
        let words: [u32; 10] = [
            0x8F08_850E, // s_lshl_b32 s8, s14, 5   (slot * 32 -> ResourceHeap byte offset)
            0xBE93_0380, // s_mov_b32 s19, 0
            0xF40C_0009,
            0x1000_0000, // s_load_dwordx8 s[0:7], s[18:19], s8
            0xBE91_0380, // s_mov_b32 s17, 0
            0xF408_0208,
            0xFA00_0000, // s_load_dwordx4 s[8:11], s[16:17], null
            0xF080_0F08,
            0x0040_0002, // image_sample v[0:3], v[2:3], s[0:7], s[8:11] (2D dim=1)
            0xBF81_0000, // s_endpgm
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let ps = NativeProgram {
            stage: HwStage::Ps,
            wave64: true,
            vgprs: 4,
            layout: vec![
                RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 14,
                    slot: 4,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 16,
                    slot: 1,
                },
                RootParam {
                    root: RootType::ResourceHeap,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 18,
                    slot: 0,
                },
            ],
            used: Vec::new(),
            postfx: Vec::new(),
            io: StageIo::None,
            code,
        };
        let meta = analyze_programs(&[ps], &HashMap::new());
        assert!(meta.resource_heap);
        let ps_meta = meta.ps.expect("ps meta extracted from image_sample");
        assert!(ps_meta.heap_slot_sources.contains(&OmmPsSlotSource::Word(
            OmmScalarWordSpec {
                src: OmmWordLoc::RootConstant { slot: 4, dword: 0 },
                shift: 0,
                mask: u32::MAX,
            }
        )));
    }

    fn make_ps_with_words(words: &[u32]) -> NativeProgram {
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        NativeProgram {
            stage: HwStage::Ps,
            wave64: true,
            vgprs: 8,
            layout: vec![
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 16,
                    slot: 1,
                },
                RootParam {
                    root: RootType::ResourceHeap,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 18,
                    slot: 0,
                },
            ],
            used: Vec::new(),
            postfx: Vec::new(),
            io: StageIo::None,
            code,
        }
    }

    #[test]
    fn analyze_ps_skips_pass1_when_kill_roots_exist_without_texture_loads() {
        // Sample fixed heap slot 7 into v[0:3], then execute v_cmpx_gt_f32 exec, v4, v5 (math/dither only).
        // `kill_roots` is non-empty, `kill_loads` is empty -> Pass 1 must NOT grab slot 7.
        let words: [u32; 10] = [
            0xBE93_0380, // s_mov_b32 s19, 0
            0xF40C_0009,
            0xFA00_00E0, // s_load_dwordx8 s[0:7], s[18:19], 224 (slot 7 * 32, soffset=null)
            0xBE91_0380, // s_mov_b32 s17, 0
            0xF408_0208,
            0xFA00_0000, // s_load_dwordx4 s[8:11], s[16:17], null
            0xF080_0F08,
            0x0040_0002, // image_sample v[0:3], v[2:3], s[0:7], s[8:11] (2D dim=1)
            0x7C28_0B04, // v_cmpx_gt_f32 exec, v4, v5 (unrelated to image_sample)
            0xBF81_0000, // s_endpgm
        ];
        let ps = make_ps_with_words(&words);
        let ps_meta = analyze_ps_program(&ps).expect("ps meta built");
        assert!(ps_meta.heap_slot_sources.is_empty());
        assert!(ps_meta.kill_table_textures.is_empty());
        // Positive control: without `v_cmpx`, Pass 1 fallback still captures slot 7.
        let no_kill = [words[0], words[1], words[2], words[3], words[4], words[5], words[6], words[7], words[9]];
        let ps_no_kill = make_ps_with_words(&no_kill);
        let fallback_meta = analyze_ps_program(&ps_no_kill).expect("ps meta built");
        assert!(fallback_meta.heap_slot_sources.contains(&OmmPsSlotSource::FixedHeapSlot(7)));
    }

    #[test]
    fn analyze_ps_recognizes_vcmp_andn2_exec_as_kill_root() {
        // Sample fixed heap slot 7 into v[0:3], compare v0 with v4 into vcc, then mask exec via
        // `s_andn2_b64 exec, exec, vcc`. Pass 0 must trace `kill_roots` -> slot 7.
        let words: [u32; 11] = [
            0xBE93_0380, // s_mov_b32 s19, 0
            0xF40C_0009,
            0xFA00_00E0, // s_load_dwordx8 s[0:7], s[18:19], 224 (slot 7 * 32, soffset=null)
            0xBE91_0380, // s_mov_b32 s17, 0
            0xF408_0208,
            0xFA00_0000, // s_load_dwordx4 s[8:11], s[16:17], null
            0xF080_0F08,
            0x0040_0002, // image_sample v[0:3], v[2:3], s[0:7], s[8:11] (2D dim=1)
            0x7C02_0900, // v_cmp_lt_f32 vcc, v0, v4
            0x8AFE_6A7E, // s_andn2_b64 exec, exec, vcc
            0xBF81_0000, // s_endpgm
        ];
        let ps = make_ps_with_words(&words);
        let ps_meta = analyze_ps_program(&ps).expect("ps meta built");
        assert!(ps_meta.heap_slot_sources.contains(&OmmPsSlotSource::FixedHeapSlot(7)));
    }

    #[test]
    fn analyze_ps_keeps_explicit_kill_texture_only_despite_loop_exec_mask() {
        // Explicit `v_cmpx_gt_f32` fed by texture A (slot 7), followed by a loop whose
        // `s_andn2_b64 exec, exec, vcc` is fed by texture B (slot 9). Only slot 7 must be captured.
        let words: [u32; 19] = [
            0xBE93_0380, // 0: s_mov_b32 s19, 0
            0xF40C_0009,
            0xFA00_00E0, // 1..2: s_load_dwordx8 s[0:7], s[18:19], 224 (slot 7)
            0xBE91_0380, // 3: s_mov_b32 s17, 0
            0xF408_0208,
            0xFA00_0000, // 4..5: s_load_dwordx4 s[8:11], s[16:17], null
            0xF080_0F08,
            0x0040_0002, // 6..7: image_sample v[0:3], v[2:3], s[0:7], s[8:11] (tex A)
            0x7C28_0900, // 8: v_cmpx_gt_f32 exec, v0, v4 (explicit kill from tex A)
            // Loop header (word 9):
            0xF40C_0509,
            0xFA00_0120, // 9..10: s_load_dwordx8 s[20:27], s[18:19], 288 (slot 9)
            0xF080_0F08,
            0x0045_0402, // 11..12: image_sample v[4:7], v[2:3], s[20:27], s[8:11] (tex B)
            0x7C02_0B04, // 13: v_cmp_lt_f32 vcc, v4, v5
            0x8AFE_6A7E, // 14: s_andn2_b64 exec, exec, vcc (loop exit mask from tex B)
            0xBF89_FFF9, // 15: s_cbranch_execnz -7 (back edge to word 9)
            0xBF81_0000, // 16: s_endpgm
            0x0000_0000,
            0x0000_0000,
        ];
        let ps = make_ps_with_words(&words[..17]);
        let ps_meta = analyze_ps_program(&ps).expect("ps meta built");
        assert_eq!(ps_meta.heap_slot_sources, vec![OmmPsSlotSource::FixedHeapSlot(7)]);
    }


    /// Diagnostic (ignored): `OMM_DUMP_FILE=<container>` prints the geometry
    /// stage's buffer loads, their descriptor sources and header traces.
    #[test]
    #[ignore]
    fn dump_geom_headers() {
        let Ok(path) = std::env::var("OMM_DUMP_FILE") else { return };
        let bytes = std::fs::read(path).unwrap();
        let c = Container::parse(&bytes).unwrap();
        let part = c.part(FourCC::DXIL).or_else(|| c.part(FourCC(*b"ACCC"))).unwrap();
        let programs = native_programs(part.data).unwrap();
        for np in &programs {
            if !matches!(np.stage, HwStage::Ms | HwStage::Vs) {
                continue;
            }
            let prog = ir::build(&np.code, np.wave64, np.vgprs).unwrap();
            let lanes = structure::structure(&prog).ok();
            let res = resource::track(&prog, &np.layout, np.stage, lanes.as_ref()).unwrap();
            let idx = IrIndex::new(&prog, &res, np);
            eprintln!("layout {:?}", np.layout.iter().map(|r| (r.root, r.slot)).collect::<Vec<_>>());
            for (b, blk) in prog.blocks.iter().enumerate() {
                for (i, inst) in blk.insts.iter().enumerate() {
                    match &inst.fields {
                        Fields::Buffer { addr, offset, format, .. } => {
                            let d = idx.desc_map.get(&(b, i)).map(|d| format!("{:?}", d.source));
                            let hs = op_vals(inst, addr).iter().find_map(|&a| idx.trace_stream_header(a));
                            eprintln!("BUF {} off={offset} fmt={format:?} src={d:?} hdr={hs:?}", inst.name());
                        }
                        Fields::Smem { .. } => eprintln!("SMEM {} addr={:?}", inst.name(), idx.scalar_map.get(&(b, i))),
                        Fields::Sop { src, .. } if inst.name() == "s_lshr_b32" => {
                            let chain = |v: Value| -> String {
                                let mut out = Vec::new();
                                let mut cur = v;
                                for _ in 0..4 {
                                    let Some(&(bb, ii)) = idx.inst_by_val.get(&cur) else {
                                        out.push("<in/phi>".to_string());
                                        break;
                                    };
                                    let x = &prog.blocks[bb].insts[ii];
                                    let extra = match &x.fields {
                                        Fields::Buffer { addr, offset, .. } => format!("(off={offset} addr={:?} src={:?})", op_vals(x, addr).iter().map(|a| idx.inst_by_val.get(a).map(|&(b2, i2)| prog.blocks[b2].insts[i2].name().to_string())).collect::<Vec<_>>(), idx.desc_map.get(&(bb, ii)).map(|d| format!("{:?}", d.source).chars().take(60).collect::<String>())),
                                        _ => String::new(),
                                    };
                                    out.push(format!("{}{extra}", x.name()));
                                    match x.reads.first() {
                                        Some(&(_, rv)) => cur = rv,
                                        None => break,
                                    }
                                }
                                out.join(" <- ")
                            };
                            let k = src.get(1).and_then(const_operand);
                            eprintln!("LSHR by {k:?}: {}", op_vals(inst, &src[0]).iter().map(|&v| chain(v)).collect::<Vec<_>>().join(" | "));
                        }

                        _ => {}
                    }
                }
            }
        }
    }
}
