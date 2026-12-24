//! The D2 passes over a finished module, ported from **larp-more-better**
//! v0.6.3 (`crates/larp-shader/src/emit/bitcode/d2.rs`, GPL-3.0). They know no
//! title: nothing here names a shader. `LARP_SHADER_D2` chooses among them
//! (`emit::switches::shader_d2`).
//!
//! - [`super::BARRIER`]: fence bits of memory nothing has written, group syncs
//!   of a group that is one wave, and barriers another one already covers.
//! - [`super::LDSRANGE`]: clamps and bounds checks decided by the interval and
//!   the known bits of their operands.
//! - [`super::WAVESPLIT`]: wave operations on a value every lane of the wave
//!   shares, and the exchange between the halves of a console wave of one the
//!   whole group shares.
//! - [`super::DESCHOIST`]: descriptor handles, resource sizes and constant
//!   buffer rows no iteration changes, made once before their loop.
//! - [`super::MEMFENCE`]: memory-only barriers that repeat.
//!
//! Where this differs from larp-more-better:
//! - Its merge of neighbouring raw reads is left out:
//!   `Module::coalesce_raw_loads` does that here, and bounds the host's view
//!   shifts by [`crate::emit::shader::SHIFT_STRUCTURE`] (larp-more-better's 12
//!   is too low for this host's table). So is its branch around reads of that
//!   table, which is off there by default.
//! - A read through a read-only view counts as one of writable memory where
//!   barriers are dropped: a writable view may lie over the same memory (see
//!   [`super::FIXED`]).
//! - A memory-only barrier keeps its group-memory fence where any thread
//!   writes group memory, and no merged barrier names both UAV scopes, which
//!   DXIL forbids.
//! - A group counts as one wave only where the program declares its wave size.

use std::hash::BuildHasherDefault;

use super::super::{
    Bin, Cast, Const, FxHashMap, FxHasher, Module, Op, Term, TypeDef, V, for_each_operand, pred,
    successors,
};
use super::uniform_analysis::{Level, Scope, UniformAnalysis};
use super::{Effect, OptContext, Tree, map_operands, mask, resolve};
use crate::emit::shader::{ROOT_CBV_SPACE, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES};

type HashSet<T> = std::collections::HashSet<T, BuildHasherDefault<FxHasher>>;

// DXIL barrier mode bits (`dx.op.barrier`, opcode 80).
const BARRIER_SYNC: u32 = 1;
const BARRIER_UAV_GLOBAL: u32 = 2;
const BARRIER_UAV_GROUP: u32 = 4;
const BARRIER_TGSM: u32 = 8;

// DXIL opcodes referenced structurally.
const DXOP_CBUFFER_LOAD_LEGACY: u64 = 59;
const DXOP_GET_DIMENSIONS: u64 = 72;
const DXOP_GROUP_ID: u64 = 94;
const DXOP_THREAD_ID_IN_GROUP: u64 = 95;
const DXOP_FLATTENED_TID: u64 = 96;
const DXOP_WAVE_LANE_INDEX: u64 = 111;
const DXOP_WAVE_ANY_TRUE: u64 = 113;
const DXOP_WAVE_ACTIVE_BALLOT: u64 = 116;
const DXOP_WAVE_READ_LANE_AT: u64 = 117;
const DXOP_WAVE_READ_LANE_FIRST: u64 = 118;
const DXOP_WAVE_ACTIVE_OP: u64 = 119;
const DXOP_WAVE_ACTIVE_BIT: u64 = 120;
const DXOP_RAW_BUFFER_LOAD: u64 = 139;
const DXOP_ANNOTATE_HANDLE: u64 = 216;
const DXOP_CREATE_HANDLE_BINDING: u64 = 217;
const DXOP_CREATE_HANDLE_HEAP: u64 = 218;
const DXOP_COUNTBITS: u64 = 31;
const DXOP_UMAX: u64 = 39;
const DXOP_UMIN: u64 = 40;
const DXOP_UBFE: u64 = 52;

// Occupancy-protective hoisting caps for D2-4 (`DESCHOIST`).
const MAX_LOOP_LIVE_IN: usize = 48;
const MAX_HOIST_PER_LOOP: usize = 16;
/// The uniform registers a loop's live-ins and hoists may come to (NVIDIA's
/// Blackwell has 63).
const MAX_LOOP_UNIFORM_REGS: usize = 44;
/// Loops of this many instructions hoist only what feeds a handle, a size or
/// a constant buffer row, and nothing where [`MEGA_LOOP_LIVE_IN`] values are
/// live into them.
const MEGA_LOOP_INSTS: usize = 1500;
const MEGA_LOOP_LIVE_IN: usize = 28;

// ---- Structural classification helpers ----

/// `mode` with at most one UAV scope: DXIL forbids naming both, and the global
/// one includes the group's.
fn one_uav_scope(mode: u32) -> u32 {
    if mode & BARRIER_UAV_GLOBAL != 0 { mode & !BARRIER_UAV_GROUP } else { mode }
}

/// The bits of `mode` and those it includes.
fn covers(mode: u32) -> u32 {
    if mode & BARRIER_UAV_GLOBAL != 0 { mode | BARRIER_UAV_GROUP } else { mode }
}

/// Whether the group is one host wave: only a wave size the program declares
/// says so.
pub(super) fn one_wave_group(ctx: &OptContext) -> bool {
    let threads = ctx.threads.map_or(0, |t| t[0].saturating_mul(t[1]).saturating_mul(t[2]));
    ctx.is_compute && threads > 0 && ctx.wave_size.is_some_and(|w| threads <= w)
}

impl Module {
    fn dx_name(&self, f: u32) -> &str {
        let name = self.funcs.get(f as usize).map_or("", |func| func.name.as_str());
        name.strip_prefix("dx.op.").unwrap_or(name)
    }

    fn call_opcode(&self, args: &[V]) -> Option<u64> {
        self.int_k(*args.first()?).map(|(_, k)| k)
    }

    /// Returns `(kind, components)` from `dx.op.annotateHandle`, if `h` is one.
    pub(super) fn handle_annotation(&self, h: V) -> Option<(i64, i64)> {
        let V::Inst(a) = h else { return None };
        let Op::Call(f, args) = &self.insts[a as usize].op else {
            return None;
        };
        if self.funcs.get(*f as usize).is_none_or(|func| func.name != "dx.op.annotateHandle") {
            return None;
        }
        let V::Const(props) = *args.get(2)? else {
            return None;
        };
        let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
            return None;
        };
        match (
            &self.consts[*fields.first()? as usize].1,
            &self.consts[*fields.get(1)? as usize].1,
        ) {
            (Const::Int(kind), Const::Int(components)) => Some((*kind, *components)),
            _ => None,
        }
    }

    pub(super) fn is_uav_handle(&self, h: V) -> bool {
        // Conservative: if annotation is missing, assume it could be a UAV.
        self.handle_annotation(h)
            .is_none_or(|(kind, _)| kind & 0x1000 != 0)
    }

    fn is_rov_handle(&self, h: V) -> bool {
        self.handle_annotation(h)
            .is_some_and(|(kind, _)| kind & 0x2000 != 0)
    }

    fn base_global(&self, mut ptr: V) -> Option<u32> {
        for _ in 0..8 {
            match ptr {
                V::Global(g) => return Some(g),
                V::Inst(i) => match &self.insts[i as usize].op {
                    Op::Gep(_, base, _) => ptr = *base,
                    _ => return None,
                },
                _ => return None,
            }
        }
        None
    }

    pub(super) fn is_lds_ptr(&self, ptr: V) -> bool {
        self.base_global(ptr).is_some_and(|g| {
            let gl = &self.globals[g as usize];
            gl.space == 3 && gl.init.is_none()
        })
    }

    pub(super) fn is_const_global_ptr(&self, ptr: V) -> bool {
        self.base_global(ptr)
            .is_some_and(|g| self.globals[g as usize].init.is_some())
    }

    /// The mode of a `dx.op.barrier` whose mode is a constant (every one the
    /// lowering makes).
    fn fixed_barrier_mode(&self, i: u32) -> Option<u32> {
        self.barrier_mode(i)
    }

    fn set_barrier_mode(&mut self, i: u32, new_mode: u32) {
        let k = self.i32(new_mode);
        if let Op::Call(_, args) = &mut self.insts[i as usize].op
            && args.len() == 2
        {
            args[1] = k;
        }
    }

    fn mem_summary(&self, reached: &[bool], effects: &[Effect]) -> MemSummary {
        let mut s = MemSummary::default();
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in &blk.body {
                let eff = self.inst_mem_effect(i, effects);
                s.has_lds_write |= eff.lds_write;
                s.has_uav_read |= eff.uav_read;
                s.has_uav_write |= eff.uav_write;
                s.has_rovs |= eff.rov;
                s.has_other_writes |= eff.other_write;
            }
        }
        s
    }

    fn inst_mem_effect(&self, i: u32, effects: &[Effect]) -> InstMemEffect {
        let mut e = InstMemEffect::default();
        match &self.insts[i as usize].op {
            Op::Load(p) => {
                if self.is_lds_ptr(*p) {
                    e.lds_read = true;
                } else if !self.is_const_global_ptr(*p) {
                    e.uav_read = true;
                }
            }
            Op::Store(p, _) => {
                if self.is_lds_ptr(*p) {
                    e.lds_write = true;
                } else {
                    e.uav_write = true;
                }
            }
            Op::AtomicRmw(_, p, _) | Op::CmpXchg(p, _, _) => {
                e.atomic = true;
                if self.is_lds_ptr(*p) {
                    e.lds_read = true;
                    e.lds_write = true;
                } else {
                    e.uav_read = true;
                    e.uav_write = true;
                }
            }
            Op::Call(f, args) => {
                let name = self.dx_name(*f);
                if name == "barrier" {
                    // (one whose mode is not a constant: nothing crosses it)
                    e.other_write = true;
                    return e;
                }
                if name.starts_with("atomic") {
                    e.atomic = true;
                    e.uav_read = true;
                    e.uav_write = true;
                    if args.get(1).is_some_and(|&h| self.is_rov_handle(h)) {
                        e.rov = true;
                    }
                    return e;
                }
                if name.starts_with("rawBufferStore")
                    || name.starts_with("bufferStore")
                    || name.starts_with("textureStore")
                {
                    e.uav_write = true;
                    if args.get(1).is_some_and(|&h| self.is_rov_handle(h)) {
                        e.rov = true;
                    }
                    return e;
                }
                if name.starts_with("rawBufferLoad")
                    || name.starts_with("bufferLoad")
                    || name.starts_with("textureLoad")
                    || name.starts_with("sample")
                    || name.starts_with("textureGather")
                {
                    if let Some(&h) = args.get(1) {
                        if self.is_rov_handle(h) {
                            e.rov = true;
                            e.uav_read = true;
                        } else if self.is_uav_handle(h) {
                            e.uav_read = true;
                        } else if !self.is_host_table_handle(h) {
                            e.srv_read = true;
                        }
                    } else {
                        e.uav_read = true;
                    }
                    return e;
                }
                if name.starts_with("storeOutput")
                    || name.starts_with("emit")
                    || name.starts_with("cut")
                    || name == "discard"
                    || name == "setMeshOutputCounts"
                {
                    e.other_write = true;
                    return e;
                }
                match effects[*f as usize] {
                    // Conservative for any unrecognized call.
                    Effect::Writes => {
                        e.uav_write = true;
                        e.other_write = true;
                    }
                    Effect::Reads => e.uav_read = true,
                    Effect::Pure | Effect::Lanes => {}
                }
            }
            _ => {}
        }
        e
    }

    /// Computes immediate post-dominators on reachable blocks using a virtual
    /// exit node at index `n = self.blocks.len()`.
    /// Blocks that cannot reach any `Ret` (e.g. infinite loops) get `ipdom = n`.
    fn post_dominators(&self, reached: &[bool]) -> Vec<usize> {
        let n = self.blocks.len();
        let vexit = n;
        // Reverse adjacency: edges from `s` -> `b` (and `vexit` -> `b` for Ret blocks).
        let mut rsuccs: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        let mut rpreds: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            match blk.term {
                Some(Term::Ret) | None => {
                    rsuccs[vexit].push(b);
                    rpreds[b].push(vexit);
                }
                Some(Term::Br(t)) => {
                    rsuccs[t].push(b);
                    rpreds[b].push(t);
                }
                Some(Term::CondBr(_, t, f)) => {
                    rsuccs[t].push(b);
                    rpreds[b].push(t);
                    if f != t {
                        rsuccs[f].push(b);
                        rpreds[b].push(f);
                    }
                }
            }
        }
        // Reverse postorder on the reverse CFG starting from `vexit`.
        let mut seen = vec![false; n + 1];
        let mut post = Vec::new();
        let mut stack = vec![(vexit, 0usize)];
        seen[vexit] = true;
        while let Some(top) = stack.last_mut() {
            let (u, k) = *top;
            top.1 += 1;
            match rsuccs[u].get(k) {
                Some(&v) if !seen[v] => {
                    seen[v] = true;
                    stack.push((v, 0));
                }
                Some(_) => {}
                None => {
                    post.push(u);
                    stack.pop();
                }
            }
        }
        post.reverse();
        let mut rpo = vec![usize::MAX; n + 1];
        for (i, &u) in post.iter().enumerate() {
            rpo[u] = i;
        }
        let mut ipdom = vec![usize::MAX; n + 1];
        ipdom[vexit] = vexit;
        let mut changed = true;
        while changed {
            changed = false;
            for &u in &post[1..] {
                let mut new = usize::MAX;
                for &p in &rpreds[u] {
                    if ipdom[p] == usize::MAX {
                        continue;
                    }
                    if new == usize::MAX {
                        new = p;
                        continue;
                    }
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while rpo[x] > rpo[y] {
                            x = ipdom[x];
                        }
                        while rpo[y] > rpo[x] {
                            y = ipdom[y];
                        }
                    }
                    new = x;
                }
                if ipdom[u] != new {
                    ipdom[u] = new;
                    changed = true;
                }
            }
        }
        for b in 0..n {
            if ipdom[b] == usize::MAX {
                ipdom[b] = vexit;
            }
        }
        ipdom
    }

    /// Finds natural loops from back-edges `latch -> header` where `header`
    /// dominates `latch`.
    fn d2_natural_loops(&self, tree: &Tree) -> Vec<NaturalLoop> {
        let mut by_header: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
        for &b in &tree.order {
            for &s in successors(self.blocks[b].term).iter() {
                if tree.dominates(s, b) {
                    by_header.entry(s).or_default().push(b);
                }
            }
        }
        let mut headers: Vec<usize> = by_header.keys().copied().collect();
        headers.sort_by_key(|&h| tree.rpo[h]);
        let mut loops = Vec::with_capacity(headers.len());
        for header in headers {
            let latches = by_header.remove(&header).unwrap_or_default();
            let mut body = HashSet::default();
            body.insert(header);
            let mut work = Vec::new();
            for &latch in &latches {
                if body.insert(latch) {
                    work.push(latch);
                }
            }
            while let Some(u) = work.pop() {
                for &p in &tree.preds[u] {
                    if body.insert(p) {
                        work.push(p);
                    }
                }
            }
            let outside_preds: Vec<usize> = tree.preds[header]
                .iter()
                .copied()
                .filter(|p| !body.contains(p))
                .collect();
            let preheader = match outside_preds.as_slice() {
                [pre]
                    if tree.dominates(*pre, header)
                        && matches!(self.blocks[*pre].term, Some(Term::Br(h)) if h == header) =>
                {
                    Some(*pre)
                }
                _ => None,
            };
            loops.push(NaturalLoop {
                header,
                latches,
                body,
                preheader,
            });
        }
        loops
    }

    /// Conservative uniformity analysis for SSA values and basic blocks.
    fn uniformity(&self, tree: &Tree, ctx: &OptContext) -> Uniformity {
        self.uniformity_from(tree, ctx, &UniformAnalysis::new(self, Scope::of_context(ctx)))
    }

    fn uniformity_from(&self, tree: &Tree, ctx: &OptContext, unified: &UniformAnalysis) -> Uniformity {
        let n_blocks = self.blocks.len();
        let n_insts = self.insts.len();
        let reached = self.reached();
        let ipdom = self.post_dominators(&reached);
        let loops = self.d2_natural_loops(tree);

        // Single-wave thread groups make WaveUniform identical to GroupUniform.
        let single_wave_group = one_wave_group(ctx);

        let proven = |i: u32, level: Level| !unified.reached(V::Inst(i)) || unified.level(V::Inst(i)) <= level;
        let mut val_group = vec![false; n_insts];
        let mut val_wave = vec![false; n_insts];
        let mut block_div_group = vec![false; n_blocks];
        let mut block_div_wave = vec![false; n_blocks];
        let mut block_ever_div_group = vec![false; n_blocks];
        let mut block_ever_div_wave = vec![false; n_blocks];

        let is_g = |val_group: &[bool], v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(i) => val_group[i as usize],
        };
        let is_w = |val_wave: &[bool], v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(i) => val_wave[i as usize],
        };

        // Fixed-point: start optimistic for blocks (`div = false`), refine values,
        // then mark blocks affected by non-uniform branches. Monotone: once a
        // block becomes divergent it stays divergent, and values are recomputed
        // conservatively from scratch each round.
        let mut settled = false;
        for _ in 0..8 {
            let mut next_g = vec![false; n_insts];
            let mut next_w = vec![false; n_insts];

            // Propagate value uniformity in RPO (up to 4 inner rounds for loops).
            for _ in 0..4 {
                let mut val_changed = false;
                for &b in &tree.order {
                    for &p in &self.blocks[b].phis {
                        let Op::Phi(inc) = &self.insts[p as usize].op else {
                            continue;
                        };
                        let g = !inc.is_empty()
                            && !block_div_group[b]
                            && inc
                                .iter()
                                .all(|&(v, from)| !block_div_group[from] && is_g(&next_g, v));
                        let w = g
                            || (!inc.is_empty()
                                && !block_div_wave[b]
                                && inc
                                    .iter()
                                    .all(|&(v, from)| !block_div_wave[from] && is_w(&next_w, v)));
                        let g = (g || (single_wave_group && w)) && proven(p, Level::Group);
                        let w = w && proven(p, Level::Wave);
                        if next_g[p as usize] != g {
                            next_g[p as usize] = g;
                            val_changed = true;
                        }
                        if next_w[p as usize] != w {
                            next_w[p as usize] = w;
                            val_changed = true;
                        }
                    }
                    for &i in &self.blocks[b].body {
                        let (g, w) = self.inst_uniformity(i, &next_g, &next_w, single_wave_group);
                        let (g, w) = (g && proven(i, Level::Group), w && proven(i, Level::Wave));
                        if next_g[i as usize] != g {
                            next_g[i as usize] = g;
                            val_changed = true;
                        }
                        if next_w[i as usize] != w {
                            next_w[i as usize] = w;
                            val_changed = true;
                        }
                    }
                }
                if !val_changed {
                    break;
                }
            }

            // Recompute divergent blocks from non-uniform branches.
            let mut next_div_g = vec![false; n_blocks];
            let mut next_div_w = vec![false; n_blocks];
            let mut next_ever_g = vec![false; n_blocks];
            let mut next_ever_w = vec![false; n_blocks];

            let mark_region = |div: &mut [bool], ever: &mut [bool], d: usize, stop: usize| {
                let mut stack: Vec<usize> = successors(self.blocks[d].term).to_vec();
                let mut seen_r = vec![false; n_blocks];
                while let Some(u) = stack.pop() {
                    if u == stop || seen_r[u] {
                        continue;
                    }
                    seen_r[u] = true;
                    div[u] = true;
                    for &s in successors(self.blocks[u].term).iter() {
                        if !seen_r[s] {
                            stack.push(s);
                        }
                    }
                }
                // `ever`: every block reachable from `d` after taking the divergent branch.
                let mut stack_e: Vec<usize> = successors(self.blocks[d].term).to_vec();
                while let Some(u) = stack_e.pop() {
                    if ever[u] {
                        continue;
                    }
                    ever[u] = true;
                    for &s in successors(self.blocks[u].term).iter() {
                        if !ever[s] {
                            stack_e.push(s);
                        }
                    }
                }
            };

            for &d in &tree.order {
                let Some(Term::CondBr(c, t, f)) = self.blocks[d].term else {
                    continue;
                };
                if t == f {
                    continue;
                }
                let stop = ipdom[d];
                if !is_g(&next_g, c) {
                    mark_region(&mut next_div_g, &mut next_ever_g, d, stop);
                }
                if !is_w(&next_w, c) {
                    mark_region(&mut next_div_w, &mut next_ever_w, d, stop);
                }
            }

            // Loops with any non-uniform latch or exiting branch mark the entire
            // loop body divergent (conservative against per-lane loop exits).
            for lp in &loops {
                let mut loop_div_g = false;
                let mut loop_div_w = false;
                for &b in &lp.body {
                    let Some(Term::CondBr(c, t, f)) = self.blocks[b].term else {
                        continue;
                    };
                    let exits_or_latches =
                        !lp.body.contains(&t) || !lp.body.contains(&f) || lp.latches.contains(&b);
                    if exits_or_latches {
                        if !is_g(&next_g, c) || next_div_g[b] {
                            loop_div_g = true;
                        }
                        if !is_w(&next_w, c) || next_div_w[b] {
                            loop_div_w = true;
                        }
                    }
                }
                if loop_div_g {
                    for &b in &lp.body {
                        next_div_g[b] = true;
                        next_ever_g[b] = true;
                    }
                }
                if loop_div_w {
                    for &b in &lp.body {
                        next_div_w[b] = true;
                        next_ever_w[b] = true;
                    }
                }
            }
            let same = next_div_g == block_div_group
                && next_div_w == block_div_wave
                && next_g == val_group
                && next_w == val_wave;
            val_group = next_g;
            val_wave = next_w;
            block_div_group = next_div_g;
            block_div_wave = next_div_w;
            block_ever_div_group = next_ever_g;
            block_ever_div_wave = next_ever_w;
            if same {
                settled = true;
                break;
            }
        }
        if !settled {
            val_group.fill(false);
            val_wave.fill(false);
            for div in [
                &mut block_div_group,
                &mut block_div_wave,
                &mut block_ever_div_group,
                &mut block_ever_div_wave,
            ] {
                div.fill(true);
            }
        }

        Uniformity {
            val_group,
            val_wave,
            block_div_group,
            block_ever_div_group,
            block_ever_div_wave,
        }
    }

    pub(super) fn is_host_table_handle(&self, h: V) -> bool {
        let V::Inst(a) = h else { return false };
        let Op::Call(fa, a_args) = &self.insts[a as usize].op else {
            return false;
        };
        if self.funcs.get(*fa as usize).is_none_or(|func| func.name != "dx.op.annotateHandle") {
            return false;
        }
        let Some(&V::Inst(b)) = a_args.get(1) else {
            return false;
        };
        let Op::Call(fb, b_args) = &self.insts[b as usize].op else {
            return false;
        };
        if self.funcs.get(*fb as usize).is_none_or(|func| func.name != "dx.op.createHandleFromBinding") {
            return false;
        }
        let Some(&V::Const(bind)) = b_args.get(1) else {
            return false;
        };
        let Const::Aggregate(fields) = &self.consts[bind as usize].1 else {
            return false;
        };
        let field = |n: usize| match self.consts[*fields.get(n)? as usize].1 {
            Const::Int(x) => Some(x as u64 & 0xffff_ffff),
            _ => None,
        };
        let tables = [SLOT_TABLES, SLOT_SHIFTS, SLOT_STRIDES].map(u64::from);
        field(0).is_some_and(|s| tables.contains(&s))
            && field(2) == Some(u64::from(ROOT_CBV_SPACE))
            && field(3) == Some(0)
    }

    fn inst_uniformity(
        &self,
        i: u32,
        g: &[bool],
        w: &[bool],
        single_wave_group: bool,
    ) -> (bool, bool) {
        let is_g = |v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(k) => g[k as usize],
        };
        let is_w = |v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(k) => w[k as usize],
        };
        let all_g = |op: &Op| {
            let mut ok = true;
            for_each_operand(op, |v| ok &= is_g(v));
            ok
        };
        let all_w = |op: &Op| {
            let mut ok = true;
            for_each_operand(op, |v| ok &= is_w(v));
            ok
        };
        let op = &self.insts[i as usize].op;
        let (ug, uw) = match op {
            Op::Bin(..)
            | Op::Cast(..)
            | Op::Cmp(..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Gep(..) => (all_g(op), all_w(op)),
            Op::Load(p) if self.is_const_global_ptr(*p) => (is_g(*p), is_w(*p)),
            Op::Call(f, args) => {
                let name = self.dx_name(*f);
                let opcode = self.call_opcode(args);
                if (name.starts_with("groupId") && opcode == Some(DXOP_GROUP_ID))
                    || name == "waveGetLaneCount"
                {
                    (true, true)
                } else if (name.starts_with("cbufferLoadLegacy")
                    && args.len() == 3
                    && opcode == Some(DXOP_CBUFFER_LOAD_LEGACY))
                    || (name == "getDimensions" && opcode == Some(DXOP_GET_DIMENSIONS))
                    || (name == "createHandleFromBinding"
                        && opcode == Some(DXOP_CREATE_HANDLE_BINDING))
                    || (name == "createHandleFromHeap" && opcode == Some(DXOP_CREATE_HANDLE_HEAP))
                    || (name == "annotateHandle" && opcode == Some(DXOP_ANNOTATE_HANDLE))
                    || ((name.starts_with("unary")
                        || name.starts_with("binary")
                        || name.starts_with("tertiary")
                        || name.starts_with("quaternary")
                        || name.starts_with("legacyF")
                        || name.starts_with("dot")
                        || name == "makeDouble.f64"
                        || name == "splitDouble.f64"
                        || name.starts_with("isSpecialFloat"))
                        && self.funcs.get(*f as usize).is_some_and(|func| func.attr == Some(super::super::Attr::ReadNone)))
                {
                    (all_g(op), all_w(op))
                } else if name.starts_with("rawBufferLoad")
                    && args.len() >= 3
                    && opcode == Some(DXOP_RAW_BUFFER_LOAD)
                    && !self.is_uav_handle(args[1])
                {
                    // Read-only SRV load at a uniform address is wave-uniform; host descriptor
                    // tables (`SLOT_TABLES`/`SLOT_SHIFTS`/`SLOT_STRIDES`) are immutable across
                    // the whole group.
                    let g_ok = self.is_host_table_handle(args[1]) && is_g(args[1]) && is_g(args[2]);
                    let w_ok = is_w(args[1]) && is_w(args[2]);
                    (g_ok, w_ok)
                } else if (name.starts_with("waveReadLaneFirst")
                    && args.len() == 2
                    && opcode == Some(DXOP_WAVE_READ_LANE_FIRST))
                    || (name == "waveActiveBallot" && opcode == Some(DXOP_WAVE_ACTIVE_BALLOT))
                    || (name == "waveAnyTrue" && opcode == Some(DXOP_WAVE_ANY_TRUE))
                    || (name.starts_with("waveActiveOp") && opcode == Some(DXOP_WAVE_ACTIVE_OP))
                    || (name.starts_with("waveActiveBit") && opcode == Some(DXOP_WAVE_ACTIVE_BIT))
                {
                    // Same across all active lanes of a wave (not necessarily across waves).
                    (false, true)
                } else if name.starts_with("waveReadLaneAt")
                    && args.len() == 3
                    && opcode == Some(DXOP_WAVE_READ_LANE_AT)
                {
                    (false, is_w(args[2]))
                } else {
                    (false, false)
                }
            }
            _ => (false, false),
        };
        (ug || (single_wave_group && uw), uw || ug)
    }

    /// Removes instructions flagged in `removed` or replaced in `repl`, and
    /// rewrites all remaining operands and branch conditions.
    fn apply_rewrites(&mut self, repl: &[Option<V>], removed: &[bool]) {
        for blk in &mut self.blocks {
            blk.phis
                .retain(|&p| repl[p as usize].is_none() && !removed[p as usize]);
            blk.body
                .retain(|&i| repl[i as usize].is_none() && !removed[i as usize]);
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(repl, v));
            }
        }
    }

    // =========================================================================
    // Pass D2-1: BARRIER
    // =========================================================================
    pub(super) fn pass_barrier(&mut self, ctx: &OptContext) -> bool {
        if (!ctx.is_compute && !ctx.is_mesh) || self.blocks.is_empty() {
            return false;
        }
        let has_barrier = self
            .blocks
            .iter()
            .any(|blk| blk.body.iter().any(|&i| self.fixed_barrier_mode(i).is_some()));
        if !has_barrier {
            return false;
        }
        let effects = self.effects();
        let tree = self.dominator_tree();
        let reached = self.reached();
        let summary = self.mem_summary(&reached, &effects);
        let unif = self.uniformity(&tree, ctx);

        let single_wave_group = one_wave_group(ctx);

        let mut removed = vec![false; self.insts.len()];
        let mut changed = false;

        // Forward-union reachability over the CFG: whether any UAV write (or
        // atomic/ROV) or LDS write can execute on ANY path from entry before
        // reaching each block/instruction. Loop back-edges propagate writes
        // back into loop headers, so any barrier inside a loop that writes
        // UAVs keeps its UAV fence, while barriers in pure-LDS loops before
        // exit-only UAV stores safely drop `BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP`.
        let n_blocks = self.blocks.len();
        let mut uav_in = vec![false; n_blocks];
        let mut uav_out = vec![false; n_blocks];
        let mut lds_in = vec![false; n_blocks];
        let mut lds_out = vec![false; n_blocks];
        let mut settled = false;
        for _ in 0..32 {
            let mut df_changed = false;
            for &b in &tree.order {
                let new_uav_in = tree.preds[b].iter().any(|&p| uav_out[p]);
                let new_lds_in = tree.preds[b].iter().any(|&p| lds_out[p]);
                let mut cur_uav = new_uav_in;
                let mut cur_lds = new_lds_in;
                for &i in &self.blocks[b].body {
                    let eff = self.inst_mem_effect(i, &effects);
                    cur_uav |= eff.uav_write || eff.atomic || eff.rov;
                    cur_lds |= eff.lds_write;
                }
                if new_uav_in != uav_in[b]
                    || cur_uav != uav_out[b]
                    || new_lds_in != lds_in[b]
                    || cur_lds != lds_out[b]
                {
                    uav_in[b] = new_uav_in;
                    uav_out[b] = cur_uav;
                    lds_in[b] = new_lds_in;
                    lds_out[b] = cur_lds;
                    df_changed = true;
                }
            }
            if !df_changed {
                settled = true;
                break;
            }
        }
        if !settled {
            uav_in.fill(true);
            lds_in.fill(true);
        }

        // Step 1: Classify individual barriers by resource-class necessity and
        // single-wave lockstep guarantee.
        for &b in &tree.order {
            let body = self.blocks[b].body.clone();
            let mut cur_uav = uav_in[b];
            let mut cur_lds = lds_in[b];
            for i in body {
                let Some(mut mode) = self.fixed_barrier_mode(i) else {
                    let eff = self.inst_mem_effect(i, &effects);
                    cur_uav |= eff.uav_write || eff.atomic || eff.rov;
                    cur_lds |= eff.lds_write;
                    continue;
                };
                let orig = mode;
                // Strip fence bits for resource classes proven never written
                // on any path reaching this barrier.
                // (A fence without a sync may face another thread's write on
                // a path this one did not take.)
                if !summary.has_lds_write || (mode & BARRIER_SYNC != 0 && !cur_lds) {
                    mode &= !BARRIER_TGSM;
                }
                if (!summary.has_uav_write || !cur_uav) && !summary.has_uav_read && !summary.has_rovs {
                    mode &= !(BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP);
                }
                // A pure compute shader with zero LDS writes, zero UAV writes, zero
                // ROVs, and zero other writes has no inter-thread data flow to sync.
                // (On mesh shaders, keep BARRIER_SYNC intact to preserve ordering
                // around `setMeshOutputCounts` while still stripping unused UAV/TGSM
                // memory fences and redundant adjacent/dominated barriers.)
                if ctx.is_compute
                    && !summary.has_lds_write
                    && !summary.has_uav_write
                    && !summary.has_rovs
                    && !summary.has_other_writes
                    && !unif.block_div_group[b]
                {
                    mode &= !BARRIER_SYNC;
                }
                // Single-wave group with zero prior divergence: host wave width
                // guarantees execution scope without a full group sync when no
                // cross-group UAV fence is requested.
                if ctx.is_compute
                    && single_wave_group
                    && !unif.block_ever_div_group[b]
                    && (mode & BARRIER_SYNC != 0)
                    && (mode & (BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP) == 0)
                    && !summary.has_rovs
                {
                    mode &= !BARRIER_SYNC;
                }

                // DXIL forbids `dx.op.barrier(80, BARRIER_SYNC)` with zero
                // memory-fence bits (`_g` or `_u`): if execution sync must
                // remain, keep the original memory-fence bits intact.
                if mode == BARRIER_SYNC {
                    mode = orig;
                }

                if mode == 0 {
                    removed[i as usize] = true;
                    changed = true;
                } else if mode != orig {
                    self.set_barrier_mode(i, mode);
                    changed = true;
                }
            }
        }

        // Step 2: Merge strictly adjacent barriers within the same block (with
        // zero intervening memory/effect/wave ops).
        for &b in &tree.order {
            let body = self.blocks[b].body.clone();
            let mut prev_bar: Option<(u32, u32)> = None;
            for i in body {
                if removed[i as usize] {
                    continue;
                }
                if let Some(mode) = self.fixed_barrier_mode(i) {
                    if let Some((prev_i, prev_mode)) = prev_bar {
                        let combined = one_uav_scope(prev_mode | mode);
                        if combined != prev_mode {
                            self.set_barrier_mode(prev_i, combined);
                        }
                        removed[i as usize] = true;
                        prev_bar = Some((prev_i, combined));
                        changed = true;
                    } else {
                        prev_bar = Some((i, mode));
                    }
                    continue;
                }
                // Any non-pure instruction breaks strict barrier adjacency.
                let is_pure = match &self.insts[i as usize].op {
                    Op::Bin(..)
                    | Op::Cast(..)
                    | Op::Cmp(..)
                    | Op::Select(..)
                    | Op::Extract(..)
                    | Op::Gep(..) => true,
                    Op::Load(p) => self.is_const_global_ptr(*p),
                    Op::Call(f, _) => effects[*f as usize] == Effect::Pure,
                    _ => false,
                };
                if !is_pure {
                    prev_bar = None;
                }
            }
        }

        // Step 3: Forward intersection dataflow over the CFG to eliminate
        // barriers dominated on ALL incoming paths by another barrier with no
        // intervening LDS/UAV/atomic/effect dependency. Loop-carried barriers
        // stay conservative because the loop back-edge kills available bits.
        let n_blocks = self.blocks.len();
        let all_bits = BARRIER_SYNC | BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP | BARRIER_TGSM;
        let mut avail_in = vec![0u32; n_blocks];
        let mut avail_out = vec![all_bits; n_blocks];
        avail_out[0] = 0;

        let step_inst = |avail: u32, i: u32, removed: &[bool]| -> u32 {
            if removed[i as usize] {
                return avail;
            }
            if let Some(mode) = self.fixed_barrier_mode(i) {
                return avail | covers(mode);
            }
            let eff = self.inst_mem_effect(i, &effects);
            if eff.atomic || eff.rov || eff.other_write {
                return 0;
            }
            let mut next = avail;
            if eff.lds_read || eff.lds_write {
                next &= !(BARRIER_SYNC | BARRIER_TGSM);
            }
            if eff.uav_read || eff.uav_write || eff.srv_read {
                next &= !(BARRIER_SYNC | BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP);
            }
            next
        };

        let mut settled = false;
        for _ in 0..16 {
            let mut df_changed = false;
            for &b in &tree.order {
                let new_in = if b == 0 || tree.preds[b].is_empty() {
                    0
                } else {
                    tree.preds[b]
                        .iter()
                        .fold(all_bits, |acc, &p| acc & avail_out[p])
                };
                let mut cur = new_in;
                for &i in &self.blocks[b].body {
                    cur = step_inst(cur, i, &removed);
                }
                if new_in != avail_in[b] || cur != avail_out[b] {
                    avail_in[b] = new_in;
                    avail_out[b] = cur;
                    df_changed = true;
                }
            }
            if !df_changed {
                settled = true;
                break;
            }
        }
        if !settled {
            avail_in.fill(0);
        }

        for &b in &tree.order {
            // Keep divergent blocks conservative.
            if unif.block_div_group[b] {
                continue;
            }
            let mut cur = avail_in[b];
            let body = self.blocks[b].body.clone();
            for i in body {
                if removed[i as usize] {
                    continue;
                }
                if let Some(mode) = self.fixed_barrier_mode(i) {
                    let needed = mode & !cur;
                    if needed == 0 {
                        removed[i as usize] = true;
                        changed = true;
                        continue;
                    }
                    cur |= covers(mode);
                } else {
                    cur = step_inst(cur, i, &removed);
                }
            }
        }

        if changed {
            let repl = vec![None; self.insts.len()];
            self.apply_rewrites(&repl, &removed);
        }
        changed
    }

    // =========================================================================
    // Pass D2-2: LDSRANGE
    // =========================================================================
    pub(super) fn pass_ldsrange(&mut self, ctx: &OptContext) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let n_insts = self.insts.len();
        let mut repl: Vec<Option<V>> = vec![None; n_insts];
        let mut changed = false;

        let threads = ctx.threads;
        // (D3D12 allows waves of up to 128 lanes.)
        let max_wave = match ctx.wave_size {
            Some(lanes) => u64::from(lanes),
            None if ctx.host_wave == 32 => 32,
            None => 128,
        };

        // Scoped ranges for SSA instructions during dominator-tree walk.
        let mut ranges: FxHashMap<V, URange> = FxHashMap::default();
        let yes = self.bool(true);
        let no = self.bool(false);

        enum Step {
            Enter(usize),
            Leave(Vec<(V, Option<URange>)>),
        }
        let mut steps = vec![Step::Enter(0)];

        while let Some(step) = steps.pop() {
            let b = match step {
                Step::Enter(b) => b,
                Step::Leave(undo) => {
                    for (v, old) in undo.into_iter().rev() {
                        match old {
                            Some(r) => {
                                ranges.insert(v, r);
                            }
                            None => {
                                ranges.remove(&v);
                            }
                        }
                    }
                    continue;
                }
            };

            let mut undo: Vec<(V, Option<URange>)> = Vec::new();

            // Dominator branch-condition refinement: single predecessor with CondBr.
            if let [p] = tree.preds[b][..]
                && let Some(Term::CondBr(c, t, f)) = self.blocks[p].term
                && t != f
            {
                self.refine_from_cond(c, b == t, &mut ranges, &mut undo, 4);
            }

            let mut set_range = |ranges: &mut FxHashMap<V, URange>, v: V, r: URange| {
                let prev = ranges.insert(v, r);
                undo.push((v, prev));
            };

            // Phis: union incoming ranges when all incoming values already have
            // known ranges (acyclic joins); loop phis stay full-width unless
            // refined by a dominating guard.
            let phis = self.blocks[b].phis.clone();
            for p in phis {
                let Some(bits) = self.int_bits(self.insts[p as usize].ty) else {
                    continue;
                };
                let Op::Phi(inc) = &self.insts[p as usize].op else {
                    continue;
                };
                let mut acc: Option<URange> = None;
                let mut all_known = !inc.is_empty();
                for &(v, _) in inc {
                    let v = resolve(&repl, v);
                    if let Some(r) = self.range_of(v, &ranges) {
                        acc = Some(match acc {
                            None => r,
                            Some(a) => a.union(r),
                        });
                    } else {
                        all_known = false;
                        break;
                    }
                }
                let r = if all_known {
                    acc.unwrap_or_else(|| URange::full(bits))
                } else {
                    URange::full(bits)
                };
                set_range(&mut ranges, V::Inst(p), r);
            }

            let body = self.blocks[b].body.clone();
            for i in body {
                let inst_ty = self.insts[i as usize].ty;
                let op = self.insts[i as usize].op.clone();
                match op {
                    Op::Cmp(p, a, b_val) if (pred::EQ..=pred::IULE).contains(&p) => {
                        let (a, b_val) = (resolve(&repl, a), resolve(&repl, b_val));
                        if let (Some(ra), Some(rb)) =
                            (self.range_of(a, &ranges), self.range_of(b_val, &ranges))
                            && let Some(holds) = eval_ucmp_range(p, ra, rb)
                        {
                            repl[i as usize] = Some(if holds { yes } else { no });
                            changed = true;
                            continue;
                        }
                    }
                    Op::Call(f, ref args) if self.dx_name(f) == "binary.i32" && args.len() == 3 => {
                        let opcode = self.call_opcode(args);
                        let a = resolve(&repl, args[1]);
                        let b_val = resolve(&repl, args[2]);
                        if let (Some(ra), Some(rb)) =
                            (self.range_of(a, &ranges), self.range_of(b_val, &ranges))
                        {
                            if opcode == Some(DXOP_UMIN) {
                                if ra.hi <= rb.lo {
                                    repl[i as usize] = Some(a);
                                    changed = true;
                                    continue;
                                }
                                if rb.hi <= ra.lo {
                                    repl[i as usize] = Some(b_val);
                                    changed = true;
                                    continue;
                                }
                            } else if opcode == Some(DXOP_UMAX) {
                                if ra.lo >= rb.hi {
                                    repl[i as usize] = Some(a);
                                    changed = true;
                                    continue;
                                }
                                if rb.lo >= ra.hi {
                                    repl[i as usize] = Some(b_val);
                                    changed = true;
                                    continue;
                                }
                            }
                        }
                    }
                    _ => {}
                }

                if let Some(bits) = self.int_bits(inst_ty) {
                    let r = self.compute_inst_range(i, bits, &repl, &ranges, threads, max_wave);
                    set_range(&mut ranges, V::Inst(i), r);
                }
            }

            steps.push(Step::Leave(undo));
            for &c in tree.children[b].iter().rev() {
                steps.push(Step::Enter(c));
            }
        }

        if changed {
            let removed = vec![false; n_insts];
            self.apply_rewrites(&repl, &removed);
        }
        changed
    }

    fn range_of(&self, v: V, ranges: &FxHashMap<V, URange>) -> Option<URange> {
        if let Some((bits, k)) = self.int_k(v) {
            return Some(URange::constant(bits, k));
        }
        ranges.get(&v).copied()
    }

    fn refine_from_cond(
        &self,
        cond: V,
        holds: bool,
        ranges: &mut FxHashMap<V, URange>,
        undo: &mut Vec<(V, Option<URange>)>,
        depth: u32,
    ) {
        if depth == 0 {
            return;
        }
        let V::Inst(i) = cond else { return };
        match self.insts[i as usize].op {
            Op::Bin(Bin::And, a, b) if holds => {
                self.refine_from_cond(a, true, ranges, undo, depth - 1);
                self.refine_from_cond(b, true, ranges, undo, depth - 1);
            }
            Op::Bin(Bin::Or, a, b) if !holds => {
                self.refine_from_cond(a, false, ranges, undo, depth - 1);
                self.refine_from_cond(b, false, ranges, undo, depth - 1);
            }
            Op::Cmp(p, a, b) if (pred::EQ..=pred::IULE).contains(&p) => {
                let eff_p = if holds { p } else { invert_ucmp(p) };
                let (var, k_bits, k, pred_eff) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((bits, k))) => (a, bits, k, eff_p),
                    (Some((bits, k)), None) => (b, bits, k, swap_ucmp(eff_p)),
                    _ => return,
                };
                let cur = self
                    .range_of(var, ranges)
                    .unwrap_or_else(|| URange::full(k_bits));
                let refined = match pred_eff {
                    pred::IULT if k > 0 => cur.intersect(URange::interval(k_bits, 0, k - 1)),
                    pred::IULE => cur.intersect(URange::interval(k_bits, 0, k)),
                    pred::IUGE => cur.intersect(URange::interval(k_bits, k, mask(k_bits))),
                    pred::IUGT if k < mask(k_bits) => {
                        cur.intersect(URange::interval(k_bits, k + 1, mask(k_bits)))
                    }
                    pred::EQ => cur.intersect(URange::constant(k_bits, k)),
                    _ => None,
                };
                if let Some(nr) = refined
                    && nr != cur
                {
                    let prev = ranges.insert(var, nr);
                    undo.push((var, prev));
                }
            }
            _ => {}
        }
    }

    fn compute_inst_range(
        &self,
        i: u32,
        bits: u32,
        repl: &[Option<V>],
        ranges: &FxHashMap<V, URange>,
        threads: Option<[u32; 3]>,
        max_wave: u64,
    ) -> URange {
        let full = URange::full(bits);
        let get = |v: V| -> URange {
            let v = resolve(repl, v);
            self.range_of(v, ranges)
                .unwrap_or_else(|| URange::full(self.int_bits(self.type_of(v)).unwrap_or(bits)))
        };
        let m = mask(bits);
        match &self.insts[i as usize].op {
            Op::Bin(op, a, b) => {
                let (ra, rb) = (get(*a), get(*b));
                match op {
                    Bin::Add => {
                        if u128::from(ra.hi) + u128::from(rb.hi) <= u128::from(m) {
                            URange::interval(bits, ra.lo + rb.lo, ra.hi + rb.hi)
                        } else {
                            full
                        }
                    }
                    Bin::Sub => {
                        if ra.lo >= rb.hi {
                            URange::interval(bits, ra.lo - rb.hi, ra.hi - rb.lo)
                        } else {
                            full
                        }
                    }
                    Bin::Mul => {
                        if u128::from(ra.hi) * u128::from(rb.hi) <= u128::from(m) {
                            URange::interval(bits, ra.lo * rb.lo, ra.hi * rb.hi)
                        } else {
                            full
                        }
                    }
                    Bin::And => {
                        let kz = (ra.known_zeros | rb.known_zeros) & m;
                        let ko = ra.known_ones & rb.known_ones & m;
                        let max_by_bits = m & !kz;
                        let hi = ra.hi.min(rb.hi).min(max_by_bits);
                        let lo = ko.min(hi);
                        URange {
                            bits,
                            lo,
                            hi,
                            known_zeros: kz | known_zeros_from_hi(bits, hi),
                            known_ones: ko,
                        }
                    }
                    Bin::Or => {
                        let pos_a = m & !ra.known_zeros;
                        let pos_b = m & !rb.known_zeros;
                        if (pos_a & pos_b) == 0 {
                            // Disjoint bits: exact sum!
                            URange {
                                bits,
                                lo: ra.lo + rb.lo,
                                hi: (ra.hi + rb.hi).min(m),
                                known_zeros: (ra.known_zeros & rb.known_zeros) & m,
                                known_ones: (ra.known_ones | rb.known_ones) & m,
                            }
                        } else {
                            let kz = (ra.known_zeros & rb.known_zeros) & m;
                            let ko = (ra.known_ones | rb.known_ones) & m;
                            let hi = (m & !kz).min(m);
                            let lo = ra.lo.max(rb.lo).max(ko).min(hi);
                            URange {
                                bits,
                                lo,
                                hi,
                                known_zeros: kz,
                                known_ones: ko,
                            }
                        }
                    }
                    Bin::Shl => {
                        if rb.lo == rb.hi && rb.lo < u64::from(bits) {
                            let s = rb.lo as u32;
                            if (u128::from(ra.hi) << s) <= u128::from(m) {
                                let lo = ra.lo << s;
                                let hi = ra.hi << s;
                                let low_zeros = if s == 0 { 0 } else { (1u64 << s) - 1 };
                                URange {
                                    bits,
                                    lo,
                                    hi,
                                    known_zeros: ((ra.known_zeros << s)
                                        | low_zeros
                                        | known_zeros_from_hi(bits, hi))
                                        & m,
                                    known_ones: (ra.known_ones << s) & m,
                                }
                            } else {
                                let low_zeros = if s == 0 { 0 } else { (1u64 << s) - 1 };
                                URange {
                                    bits,
                                    lo: 0,
                                    hi: m & !low_zeros,
                                    known_zeros: ((ra.known_zeros << s) | low_zeros) & m,
                                    known_ones: (ra.known_ones << s) & m,
                                }
                            }
                        } else {
                            full
                        }
                    }
                    Bin::LShr => {
                        if rb.lo == rb.hi && rb.lo < u64::from(bits) {
                            let s = rb.lo as u32;
                            let lo = ra.lo >> s;
                            let hi = ra.hi >> s;
                            let high_zeros = m & !(m >> s);
                            URange {
                                bits,
                                lo,
                                hi,
                                known_zeros: ((ra.known_zeros >> s)
                                    | high_zeros
                                    | known_zeros_from_hi(bits, hi))
                                    & m,
                                known_ones: (ra.known_ones >> s) & m,
                            }
                        } else {
                            URange::interval(bits, 0, ra.hi)
                        }
                    }
                    Bin::UDiv if rb.lo >= 1 => URange::interval(bits, ra.lo / rb.hi, ra.hi / rb.lo),
                    Bin::URem if rb.lo >= 1 => {
                        URange::interval(bits, 0, ra.hi.min(rb.hi.saturating_sub(1)))
                    }
                    _ => full,
                }
            }
            Op::Cast(Cast::ZExt, x) => {
                let rx = get(*x);
                URange::interval(bits, rx.lo, rx.hi)
            }
            Op::Cast(Cast::Trunc, x) => {
                let rx = get(*x);
                if rx.hi <= m {
                    URange::interval(bits, rx.lo, rx.hi)
                } else {
                    full
                }
            }
            Op::Select(c, t, f) => {
                let mut rt = get(*t);
                let mut rf = get(*f);
                // Recognize inline bounds-clamp select: `select (x < K), x, fallback`.
                let c = resolve(repl, *c);
                let (t_r, f_r) = (resolve(repl, *t), resolve(repl, *f));
                if let V::Inst(ci) = c
                    && let Op::Cmp(p, ca, cb) = self.insts[ci as usize].op
                    && (pred::IUGT..=pred::IULE).contains(&p)
                    && let Some((_, k)) = self.int_k(cb)
                {
                    if ca == t_r {
                        if p == pred::IULT && k > 0 {
                            rt.hi = rt.hi.min(k - 1);
                            rt.lo = rt.lo.min(rt.hi);
                        } else if p == pred::IULE {
                            rt.hi = rt.hi.min(k);
                            rt.lo = rt.lo.min(rt.hi);
                        }
                    }
                    if ca == f_r {
                        if p == pred::IUGE && k > 0 {
                            rf.hi = rf.hi.min(k - 1);
                            rf.lo = rf.lo.min(rf.hi);
                        } else if p == pred::IUGT {
                            rf.hi = rf.hi.min(k);
                            rf.lo = rf.lo.min(rf.hi);
                        }
                    }
                }
                rt.union(rf)
            }
            Op::Call(f, args) => {
                let name = self.dx_name(*f);
                let opcode = self.call_opcode(args);
                if name == "flattenedThreadIdInGroup.i32" && opcode == Some(DXOP_FLATTENED_TID) {
                    if let Some(t) = threads {
                        let total = u64::from(t[0]) * u64::from(t[1]) * u64::from(t[2]);
                        if total >= 1 {
                            return URange::interval(bits, 0, (total - 1).min(m));
                        }
                    }
                } else if name == "threadIdInGroup.i32"
                    && opcode == Some(DXOP_THREAD_ID_IN_GROUP)
                    && let Some(t) = threads
                    && let Some((_, comp)) = args.get(1).and_then(|&v| self.int_k(v))
                    && (comp as usize) < 3
                {
                    let dim = u64::from(t[comp as usize]);
                    if dim >= 1 {
                        return URange::interval(bits, 0, (dim - 1).min(m));
                    }
                } else if name == "waveGetLaneIndex" && opcode == Some(DXOP_WAVE_LANE_INDEX) {
                    return URange::interval(bits, 0, max_wave.saturating_sub(1).min(m));
                } else if name == "binary.i32" && args.len() == 3 {
                    let ra = get(args[1]);
                    let rb = get(args[2]);
                    if opcode == Some(DXOP_UMIN) {
                        return URange::interval(bits, ra.lo.min(rb.lo), ra.hi.min(rb.hi));
                    }
                    if opcode == Some(DXOP_UMAX) {
                        return URange::interval(bits, ra.lo.max(rb.lo), ra.hi.max(rb.hi));
                    }
                } else if name == "unaryBits.i32"
                    && args.len() == 2
                    && opcode == Some(DXOP_COUNTBITS)
                {
                    return URange::interval(bits, 0, 32);
                } else if name == "tertiary.i32"
                    && args.len() == 4
                    && opcode == Some(DXOP_UBFE)
                    && let Some((_, width)) = self.int_k(args[1])
                {
                    // Not in larp-more-better: this host's `FOLD` makes a
                    // shift left and back right one `Ubfe`
                    // (`fold_bitfield_extracts`). Of `width` bits (mod 32;
                    // 0 gives 0), and of the value shifted right by a
                    // constant offset (mod 32) at most.
                    let width = (width & 31) as u32;
                    let mut hi = if width == 0 { 0 } else { mask(width) };
                    if let Some((_, offset)) = self.int_k(args[2]) {
                        hi = hi.min(get(args[3]).hi >> (offset & 31));
                    }
                    return URange::interval(bits, 0, hi.min(m));
                }
                full
            }
            _ => full,
        }
    }

    // =========================================================================
    // Pass D2-3: WAVESPLIT
    // =========================================================================
    pub(super) fn pass_wavesplit(&mut self, ctx: &OptContext) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let unified = UniformAnalysis::new(self, Scope::of_context(ctx));
        let unif = self.uniformity_from(&tree, ctx, &unified);
        let n_insts = self.insts.len();
        let mut repl: Vec<Option<V>> = vec![None; n_insts];
        let mut substituted: Vec<u32> = Vec::new();
        let mut removed = vec![false; n_insts];
        let mut changed = false;

        let threads_total = ctx
            .threads
            .map(|t| t[0].saturating_mul(t[1]).saturating_mul(t[2]))
            .unwrap_or(0);
        // Exact known full-wave mask when every lane in the wave is active:
        // only when host wave size is unambiguously known and divides group size.
        let full_wave_dwords: Option<(u32, u32)> = if ctx.is_compute && threads_total > 0 {
            if ctx.wave_size == Some(32) && threads_total.is_multiple_of(32) {
                Some((u32::MAX, 0))
            } else if ctx.wave_size == Some(64) && threads_total.is_multiple_of(64) {
                Some((u32::MAX, u32::MAX))
            } else {
                None
            }
        } else {
            None
        };

        let is_wave_unif = |v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(k) => unif.val_wave[k as usize],
        };
        let is_group_unif = |v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(k) => unif.val_group[k as usize],
        };

        // Step 1: Specialize wave intrinsics on proven WaveUniform operands.
        // Track uniform ballot folds (ballot_inst -> (pred, d0, d1)) so downstream
        // `Extract(ballot, k)` instructions fold without creating invalid aggregates.
        let mut ballot_zero: HashSet<u32> = HashSet::default();
        let mut ballot_full: FxHashMap<u32, (V, u32, u32)> = FxHashMap::default();
        let mut ballot_from_live: FxHashMap<u32, (V, V)> = FxHashMap::default();

        for &b in &tree.order {
            let mut live_true_ballot: Option<V> = None;
            let body = self.blocks[b].body.clone();
            for i in body {
                let op = self.insts[i as usize].op.clone();
                match op {
                    Op::Call(f, args) => {
                        let name = self.dx_name(f);
                        let opcode = self.call_opcode(&args);
                        // Specialize uniform wave intrinsics:
                        // readfirstlane / readLaneAt / waveAnyTrue / AND|OR / MIN|MAX of uniform -> uniform.
                        if (name.starts_with("waveReadLaneFirst")
                            && args.len() == 2
                            && opcode == Some(DXOP_WAVE_READ_LANE_FIRST))
                            || (name.starts_with("waveReadLaneAt")
                                && args.len() == 3
                                && opcode == Some(DXOP_WAVE_READ_LANE_AT))
                            || (name == "waveAnyTrue"
                                && args.len() == 2
                                && opcode == Some(DXOP_WAVE_ANY_TRUE))
                            || (name.starts_with("waveActiveBit")
                                && args.len() == 3
                                && opcode == Some(DXOP_WAVE_ACTIVE_BIT)
                                && matches!(self.int_k(args[2]), Some((_, 0 | 1))))
                            || (name.starts_with("waveActiveOp")
                                && args.len() == 4
                                && opcode == Some(DXOP_WAVE_ACTIVE_OP)
                                && matches!(self.int_k(args[2]), Some((_, 2 | 3))))
                        {
                            let x = resolve(&repl, args[1]);
                            if is_wave_unif(x) {
                                repl[i as usize] = Some(x);
                                substituted.push(i);
                                changed = true;
                            }
                        }
                        // waveActiveBallot(pred) specialization
                        else if name == "waveActiveBallot"
                            && args.len() == 2
                            && opcode == Some(DXOP_WAVE_ACTIVE_BALLOT)
                        {
                            let p = resolve(&repl, args[1]);
                            if self.int_k(p).is_some_and(|(_, k)| k == 0) {
                                ballot_zero.insert(i);
                            } else if is_wave_unif(p) && unified.resolves_at(&repl, args[1], b, Level::Wave) {
                                if !unif.block_ever_div_wave[b]
                                    && let Some((d0, d1)) = full_wave_dwords
                                {
                                    ballot_full.insert(i, (p, d0, d1));
                                } else if self.int_k(p).is_some_and(|(_, k)| k != 0) {
                                    live_true_ballot = Some(V::Inst(i));
                                } else if let Some(live_b) = live_true_ballot {
                                    ballot_from_live.insert(i, (p, live_b));
                                }
                            }
                        }
                    }
                    Op::Extract(agg, lane) => {
                        let agg = resolve(&repl, agg);
                        if let V::Inst(bi) = agg {
                            if ballot_zero.contains(&bi) {
                                let z = self.i32(0);
                                repl[i as usize] = Some(z);
                                changed = true;
                            } else if let Some(&(p, d0, d1)) = ballot_full.get(&bi) {
                                let mask_word = match lane {
                                    0 => d0,
                                    1 => d1,
                                    _ => 0,
                                };
                                if mask_word == 0 {
                                    let z = self.i32(0);
                                    repl[i as usize] = Some(z);
                                    changed = true;
                                } else if self.int_k(p).is_some_and(|(_, k)| k != 0) {
                                    let k = self.i32(mask_word);
                                    repl[i as usize] = Some(k);
                                    changed = true;
                                } else {
                                    let k = self.i32(mask_word);
                                    let z = self.i32(0);
                                    self.insts[i as usize].op = Op::Select(p, k, z);
                                    changed = true;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // Handle `ballot_from_live` extractions by inserting `Extract(live_b, lane)` +
        // `Select(p, extracted, 0)` cleanly at the exact position of the original Extract.
        if !ballot_from_live.is_empty() {
            for &b in &tree.order {
                let old_body = std::mem::take(&mut self.blocks[b].body);
                let mut new_body = Vec::with_capacity(old_body.len());
                for i in old_body {
                    if let Op::Extract(agg, lane) = self.insts[i as usize].op
                        && let V::Inst(bi) = resolve(&repl, agg)
                        && let Some(&(p, live_b)) = ballot_from_live.get(&bi)
                    {
                        let ty = self.insts[i as usize].ty;
                        let ext_id = self.insts.len() as u32;
                        self.insts.push(super::super::Inst {
                            ty,
                            op: Op::Extract(live_b, lane),
                        });
                        repl.push(None);
                        removed.push(false);
                        let z = self.i32(0);
                        self.insts[i as usize].op = Op::Select(p, V::Inst(ext_id), z);
                        new_body.push(ext_id);
                        new_body.push(i);
                        changed = true;
                        continue;
                    }
                    new_body.push(i);
                }
                self.blocks[b].body = new_body;
            }
        }

        // Step 2: Eliminate wave64 split-wave LDS cross-half exchange sequences
        // (`exchange_halves`) when the exchanged value `mine` is proven
        // `GroupUniform` and the block is group-uniformly reached (`!div_group`).
        //
        // Exact pattern emitted by `lower.rs::exchange_halves`:
        //   store(lds[pair + half], mine)        where pair is internal exchange slot (>= title_lds_dwords)
        //   barrier(SYNC | TGSM)                 (mode == 9)
        //   lo = load(lds[pair])
        //   hi = load(lds[pair + 1])
        //   barrier(SYNC | TGSM)                 (mode == 9)
        if ctx.is_compute && ctx.total_lds_dwords > ctx.title_lds_dwords {
            for &b in &tree.order {
                if unif.block_div_group[b] {
                    continue;
                }
                let body = self.blocks[b].body.clone();
                let mut pos = 0usize;
                while pos < body.len() {
                    let st_i = body[pos];
                    let Op::Store(st_ptr, mine_raw) = self.insts[st_i as usize].op else {
                        pos += 1;
                        continue;
                    };
                    let mine = resolve(&repl, mine_raw);
                    if !self.is_lds_ptr(st_ptr)
                        || !is_group_unif(mine)
                        || !unified.resolves_at(&repl, mine_raw, b, Level::Group)
                    {
                        pos += 1;
                        continue;
                    }
                    let Some(pair_val) = self.exchange_store_pair(st_ptr, ctx.title_lds_dwords)
                    else {
                        pos += 1;
                        continue;
                    };
                    // Scan forward within the same block for:
                    //   bar1 (mode 9), load lo (pair_val), load hi (pair_val + 1), bar2 (mode 9)
                    // with only pure GEPs / Adds / Constants in between.
                    let mut k = pos + 1;
                    let mut bar1 = None;
                    let mut lo_load = None;
                    let mut hi_load = None;
                    let mut bar2 = None;
                    let mut aborted = false;
                    while k < body.len() && k <= pos + 16 {
                        let cur = body[k];
                        if removed[cur as usize] {
                            k += 1;
                            continue;
                        }
                        if let Some(m) = self.fixed_barrier_mode(cur) {
                            if m == (BARRIER_SYNC | BARRIER_TGSM) {
                                if bar1.is_none() {
                                    bar1 = Some(cur);
                                } else if lo_load.is_some() && hi_load.is_some() {
                                    bar2 = Some(cur);
                                    break;
                                } else {
                                    aborted = true;
                                    break;
                                }
                            } else {
                                aborted = true;
                                break;
                            }
                        } else if let Op::Load(lp) = self.insts[cur as usize].op {
                            if bar1.is_some() && self.is_lds_ptr(lp) {
                                if lo_load.is_none() && self.lds_gep_index(lp) == Some(pair_val) {
                                    lo_load = Some(cur);
                                } else if hi_load.is_none()
                                    && self.is_index_plus_one(self.lds_gep_index(lp), pair_val)
                                {
                                    hi_load = Some(cur);
                                } else {
                                    aborted = true;
                                    break;
                                }
                            } else {
                                aborted = true;
                                break;
                            }
                        } else if matches!(
                            self.insts[cur as usize].op,
                            Op::Gep(..) | Op::Bin(Bin::Add, ..)
                        ) {
                            // Pure address math for the exchange loads.
                        } else {
                            aborted = true;
                            break;
                        }
                        k += 1;
                    }
                    if !aborted
                        && let (Some(b1), Some(lo), Some(hi), Some(b2)) =
                            (bar1, lo_load, hi_load, bar2)
                    {
                        repl[lo as usize] = Some(mine);
                        repl[hi as usize] = Some(mine);
                        removed[st_i as usize] = true;
                        removed[b1 as usize] = true;
                        removed[b2 as usize] = true;
                        changed = true;
                        pos = k + 1;
                        continue;
                    }
                    pos += 1;
                }
            }
        }

        if changed {
            unified.keep_uniform_substitutions(&mut repl, &substituted);
            self.apply_rewrites(&repl, &removed);
        }
        changed
    }

    fn lds_gep_index(&self, ptr: V) -> Option<V> {
        let V::Inst(i) = ptr else { return None };
        let Op::Gep(_, base, idx) = &self.insts[i as usize].op else {
            return None;
        };
        if !self.is_lds_ptr(*base) || idx.len() != 2 {
            return None;
        }
        Some(idx[1])
    }

    /// Checks whether `st_ptr` is `gep(lds, 0, add(pair, half))` where `pair`
    /// is derived from a constant slot `>= title_lds_dwords`.
    fn exchange_store_pair(&self, st_ptr: V, title_lds_dwords: u32) -> Option<V> {
        let idx = self.lds_gep_index(st_ptr)?;
        let V::Inst(add_i) = idx else { return None };
        let Op::Bin(Bin::Add, a, b) = self.insts[add_i as usize].op else {
            return None;
        };
        let is_internal_pair = |p: V| -> bool {
            let V::Inst(pi) = p else { return false };
            if let Op::Bin(Bin::Add, x, y) = self.insts[pi as usize].op {
                self.int_k(x)
                    .is_some_and(|(_, k)| k >= u64::from(title_lds_dwords))
                    || self
                        .int_k(y)
                        .is_some_and(|(_, k)| k >= u64::from(title_lds_dwords))
            } else {
                false
            }
        };
        if is_internal_pair(a) {
            Some(a)
        } else if is_internal_pair(b) {
            Some(b)
        } else {
            None
        }
    }

    fn is_index_plus_one(&self, idx: Option<V>, base: V) -> bool {
        let Some(V::Inst(i)) = idx else { return false };
        if let Op::Bin(Bin::Add, a, b) = self.insts[i as usize].op {
            if (a == base && self.int_k(b).is_some_and(|(_, k)| k == 1))
                || (b == base && self.int_k(a).is_some_and(|(_, k)| k == 1))
            {
                return true;
            }
            // Match constant-folded `(x + k) + 1 -> x + (k + 1)`.
            let split_const = |x: V, y: V| -> Option<(V, u64)> {
                if let Some((_, k)) = self.int_k(y) {
                    Some((x, k))
                } else if let Some((_, k)) = self.int_k(x) {
                    Some((y, k))
                } else {
                    None
                }
            };
            if let V::Inst(bi) = base
                && let Op::Bin(Bin::Add, ba, bb) = self.insts[bi as usize].op
                && let (Some((iv, ik)), Some((bv, bk))) = (split_const(a, b), split_const(ba, bb))
            {
                return iv == bv && ik == bk.wrapping_add(1);
            }
        }
        false
    }

    // =========================================================================
    // Pass D2-4: DESCHOIST + Bounded Dominating Descriptor/CBV CSE
    // =========================================================================
    pub(super) fn pass_deschoist(&mut self, ctx: &OptContext) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let mut changed = self.deschoist_loops(ctx);
        if self.desccse_dominating() {
            changed = true;
        }
        changed
    }

    /// Eliminates redundant dominating pure descriptor handle creations
    /// (`createHandleFromBinding`, `createHandleFromHeap`, `annotateHandle`),
    /// `getDimensions`, and `cbufferLoadLegacy` calls within a bounded live
    /// range so straight-line G-buffer/material pixel shaders avoid repeated
    /// handle construction without inflating register pressure.
    fn desccse_dominating(&mut self) -> bool {
        /// Maximum instruction gap within the same block (protects VGPR/UR pressure).
        const MAX_DESCCSE_DISTANCE: usize = 96;
        /// Maximum dominator-tree depth gap for cross-block reuse.
        const MAX_DESCCSE_DOM_DEPTH: usize = 2;

        let tree = self.dominator_tree();
        if tree.order.is_empty() {
            return false;
        }
        let effects = self.effects();

        // Build dominator-tree children lists for scoped DFS pre-order walk.
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); self.blocks.len()];
        for &b in &tree.order {
            let p = tree.idom[b];
            if p != b && p < self.blocks.len() {
                children[p].push(b);
            }
        }

        #[derive(Clone, PartialEq, Eq, Hash)]
        struct DescKey {
            func: u32,
            args: Vec<V>,
        }

        // Map key -> (defining inst, defining block, block body pos, dom depth).
        let mut active: FxHashMap<DescKey, (u32, usize, usize, usize)> = FxHashMap::default();
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;

        let is_eligible_call = |m: &Self, f: u32, args: &[V]| -> bool {
            if effects[f as usize] != Effect::Pure {
                return false;
            }
            let name = m.dx_name(f);
            let opcode = m.call_opcode(args);
            (name == "createHandleFromBinding" && opcode == Some(DXOP_CREATE_HANDLE_BINDING))
                || (name == "createHandleFromHeap" && opcode == Some(DXOP_CREATE_HANDLE_HEAP))
                || (name == "annotateHandle" && opcode == Some(DXOP_ANNOTATE_HANDLE))
                || (name == "getDimensions" && opcode == Some(DXOP_GET_DIMENSIONS))
                || (name.starts_with("cbufferLoadLegacy")
                    && args.len() == 3
                    && opcode == Some(DXOP_CBUFFER_LOAD_LEGACY))
        };

        // Explicit DFS stack: (block, dom_depth, enter/exit).
        enum Step {
            Enter(usize, usize),
            Exit(Vec<(DescKey, Option<(u32, usize, usize, usize)>)>),
        }
        let mut stack = vec![Step::Enter(tree.order[0], 0)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Exit(undo) => {
                    for (k, prev) in undo.into_iter().rev() {
                        match prev {
                            Some(entry) => {
                                active.insert(k, entry);
                            }
                            None => {
                                active.remove(&k);
                            }
                        }
                    }
                }
                Step::Enter(b, depth) => {
                    let mut undo: Vec<(DescKey, Option<(u32, usize, usize, usize)>)> = Vec::new();
                    for (pos, &i) in self.blocks[b].body.iter().enumerate() {
                        let inst = &self.insts[i as usize];
                        if self.types[inst.ty.0 as usize] == TypeDef::Void {
                            continue;
                        }
                        let Op::Call(f, ref args) = inst.op else {
                            continue;
                        };
                        if !is_eligible_call(self, f, args) {
                            continue;
                        }
                        let resolved_args: Vec<V> = args.iter().map(|&a| resolve(&repl, a)).collect();
                        let key = DescKey { func: f, args: resolved_args };
                        if let Some(&(prev_i, prev_b, prev_pos, prev_depth)) = active.get(&key) {
                            let within_bound = if prev_b == b {
                                pos.saturating_sub(prev_pos) <= MAX_DESCCSE_DISTANCE
                            } else {
                                depth.saturating_sub(prev_depth) <= MAX_DESCCSE_DOM_DEPTH
                                    && pos <= MAX_DESCCSE_DISTANCE
                            };
                            if within_bound {
                                repl[i as usize] = Some(V::Inst(prev_i));
                                changed = true;
                                continue;
                            }
                        }
                        let old = active.insert(key.clone(), (i, b, pos, depth));
                        undo.push((key, old));
                    }
                    stack.push(Step::Exit(undo));
                    for &c in children[b].iter().rev() {
                        stack.push(Step::Enter(c, depth + 1));
                    }
                }
            }
        }

        if changed {
            let removed = vec![false; self.insts.len()];
            self.apply_rewrites(&repl, &removed);
        }
        changed
    }

    fn deschoist_loops(&mut self, ctx: &OptContext) -> bool {
        let tree = self.dominator_tree();
        let loops = self.d2_natural_loops(&tree);
        if loops.is_empty() {
            return false;
        }
        let effects = self.effects();
        let unif = self.uniformity(&tree, ctx);

        // Map each instruction to its defining block.
        let mut def_block = vec![usize::MAX; self.insts.len()];
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def_block[i as usize] = b;
            }
        }

        let mut changed = false;
        for lp in &loops {
            let Some(pre) = lp.preheader else {
                continue;
            };
            // Occupancy check: count distinct SSA values defined outside the loop
            // and used inside it. Skip hoisting if register pressure is already high.
            let mut live_in: HashSet<u32> = HashSet::default();
            for &b in &lp.body {
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(u) = v
                            && def_block[u as usize] != usize::MAX
                            && !lp.body.contains(&def_block[u as usize])
                        {
                            live_in.insert(u);
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(u), ..)) = self.blocks[b].term
                    && def_block[u as usize] != usize::MAX
                    && !lp.body.contains(&def_block[u as usize])
                {
                    live_in.insert(u);
                }
            }
            if live_in.len() > MAX_LOOP_LIVE_IN {
                continue;
            }
            let loop_insts: usize = lp.body.iter().map(|&b| self.blocks[b].body.len()).sum();
            let mega = loop_insts >= MEGA_LOOP_INSTS;
            if mega && live_in.len() >= MEGA_LOOP_LIVE_IN {
                continue;
            }
            let ur_width = |m: &Self, u: u32| -> usize {
                match m.types.get(m.insts[u as usize].ty.0 as usize) {
                    Some(TypeDef::Struct(_, fields)) => fields.len().clamp(1, 4),
                    Some(TypeDef::Int(64)) | Some(TypeDef::Double) => 2,
                    _ => 1,
                }
            };
            let ur_live_in: usize = live_in
                .iter()
                .filter(|&&u| unif.val_group[u as usize] || unif.val_wave[u as usize])
                .map(|&u| ur_width(self, u))
                .sum();
            let mut ur_budget_used = ur_live_in;
            if ur_budget_used >= MAX_LOOP_UNIFORM_REGS {
                continue;
            }

            // Compute loop exit blocks (blocks inside the loop that have a successor outside).
            let exit_blocks: Vec<usize> = lp
                .body
                .iter()
                .copied()
                .filter(|&b| {
                    successors(self.blocks[b].term)
                        .iter()
                        .any(|s| !lp.body.contains(s))
                })
                .collect();

            // Blocks in RPO order belonging to this loop.
            let loop_blocks: Vec<usize> = tree
                .order
                .iter()
                .copied()
                .filter(|b| lp.body.contains(b))
                .collect();

            let mut hoisted_count = 0usize;
            let mut hoisted_set: HashSet<u32> = HashSet::default();
            let mut hoisted_order: Vec<u32> = Vec::new();
            let mut sim_def_block = mega.then(|| def_block.clone());

            // Iteratively hoist invariant descriptor handles, resource-size queries,
            // cbuffer loads, and uniform pure address arithmetic feeding them.
            for _ in 0..4 {
                if hoisted_count >= MAX_HOIST_PER_LOOP {
                    break;
                }
                let mut round_hoisted = false;
                for &b in &loop_blocks {
                    if hoisted_count >= MAX_HOIST_PER_LOOP {
                        break;
                    }
                    let guaranteed_exec =
                        b == lp.header || exit_blocks.iter().all(|&ex| tree.dominates(b, ex));
                    if let Some(ref mut sim_def) = sim_def_block {
                        let body_snapshot = self.blocks[b].body.clone();
                        for i in body_snapshot {
                            if hoisted_set.contains(&i) || hoisted_order.len() >= 64 {
                                continue;
                            }
                            let is_anchor = matches!(
                                &self.insts[i as usize].op,
                                Op::Call(..) | Op::Extract(..)
                            );
                            let inst_ur_cost = if is_anchor
                                && (unif.val_group[i as usize] || unif.val_wave[i as usize])
                            {
                                ur_width(self, i)
                            } else {
                                0
                            };
                            if (!is_anchor || hoisted_count < MAX_HOIST_PER_LOOP)
                                && ur_budget_used + inst_ur_cost <= MAX_LOOP_UNIFORM_REGS
                                && self.can_hoist_inst(
                                    i,
                                    guaranteed_exec,
                                    pre,
                                    &lp.body,
                                    sim_def,
                                    &tree,
                                    &effects,
                                    &unif,
                                )
                            {
                                sim_def[i as usize] = pre;
                                hoisted_set.insert(i);
                                hoisted_order.push(i);
                                if is_anchor {
                                    hoisted_count += 1;
                                }
                                ur_budget_used += inst_ur_cost;
                                round_hoisted = true;
                            }
                        }
                    } else {
                        let old_body = std::mem::take(&mut self.blocks[b].body);
                        let mut kept = Vec::with_capacity(old_body.len());
                        for i in old_body {
                            let inst_ur_cost = if unif.val_group[i as usize] || unif.val_wave[i as usize]
                            {
                                ur_width(self, i)
                            } else {
                                0
                            };
                            if hoisted_count < MAX_HOIST_PER_LOOP
                                && ur_budget_used + inst_ur_cost <= MAX_LOOP_UNIFORM_REGS
                                && self.can_hoist_inst(
                                    i,
                                    guaranteed_exec,
                                    pre,
                                    &lp.body,
                                    &def_block,
                                    &tree,
                                    &effects,
                                    &unif,
                                )
                            {
                                self.blocks[pre].body.push(i);
                                def_block[i as usize] = pre;
                                hoisted_set.insert(i);
                                hoisted_count += 1;
                                ur_budget_used += inst_ur_cost;
                                round_hoisted = true;
                                changed = true;
                            } else {
                                kept.push(i);
                            }
                        }
                        self.blocks[b].body = kept;
                    }
                }
                if !round_hoisted {
                    break;
                }
            }
            if !hoisted_order.is_empty() {
                // Prune orphan pure integer arithmetic hoists (`add %base, const`, `lshr`, `shl`)
                // that do NOT transitively feed any hoisted handle, getDimensions, or CBV load.
                let mut useful: HashSet<u32> = HashSet::default();
                let mut work: Vec<u32> = Vec::new();
                for &i in &hoisted_order {
                    let is_anchor = matches!(
                        &self.insts[i as usize].op,
                        Op::Call(..) | Op::Extract(..)
                    );
                    if is_anchor && useful.insert(i) {
                        work.push(i);
                    }
                }
                while let Some(u) = work.pop() {
                    for_each_operand(&self.insts[u as usize].op, |v| {
                        if let V::Inst(op_id) = v
                            && hoisted_set.contains(&op_id)
                            && useful.insert(op_id)
                        {
                            work.push(op_id);
                        }
                    });
                }
                if !useful.is_empty() {
                    for &b in &loop_blocks {
                        self.blocks[b].body.retain(|i| !useful.contains(i));
                    }
                    for i in hoisted_order {
                        if useful.contains(&i) {
                            self.blocks[pre].body.push(i);
                            def_block[i as usize] = pre;
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn can_hoist_inst(
        &self,
        i: u32,
        guaranteed_exec: bool,
        pre: usize,
        loop_body: &HashSet<usize>,
        def_block: &[usize],
        tree: &Tree,
        effects: &[Effect],
        unif: &Uniformity,
    ) -> bool {
        let inst = &self.insts[i as usize];
        // Never hoist void instructions.
        if self.types[inst.ty.0 as usize] == TypeDef::Void {
            return false;
        }
        // Categorize whether this instruction is a targeted descriptor/address/size op.
        let eligible = match &inst.op {
            Op::Call(f, args) => {
                if effects[*f as usize] != Effect::Pure {
                    return false;
                }
                let name = self.dx_name(*f);
                let opcode = self.call_opcode(args);
                if name == "createHandleFromBinding"
                    && opcode == Some(DXOP_CREATE_HANDLE_BINDING)
                {
                    true
                } else if (name == "createHandleFromHeap"
                    && opcode == Some(DXOP_CREATE_HANDLE_HEAP))
                    || (name == "annotateHandle" && opcode == Some(DXOP_ANNOTATE_HANDLE))
                {
                    guaranteed_exec
                } else if (name == "getDimensions" && opcode == Some(DXOP_GET_DIMENSIONS))
                    || (name.starts_with("cbufferLoadLegacy")
                        && args.len() == 3
                        && opcode == Some(DXOP_CBUFFER_LOAD_LEGACY))
                {
                    guaranteed_exec
                } else {
                    false
                }
            }
            Op::Extract(agg, _) => {
                // Only hoist extracts of hoisted/invariant cbuffer or getDimensions calls.
                matches!(
                    *agg,
                    V::Inst(a) if !loop_body.contains(&def_block[a as usize])
                ) && unif.val_wave[i as usize]
            }
            Op::Bin(op, ..) => {
                // Non-trapping uniform integer address/index arithmetic.
                let safe_op = matches!(
                    op,
                    Bin::Add
                        | Bin::Sub
                        | Bin::Mul
                        | Bin::And
                        | Bin::Or
                        | Bin::Xor
                        | Bin::Shl
                        | Bin::LShr
                        | Bin::AShr
                );
                safe_op && self.int_bits(inst.ty).is_some() && unif.val_wave[i as usize]
            }
            Op::Cast(Cast::Bitcast | Cast::ZExt | Cast::SExt | Cast::Trunc, _) => {
                unif.val_wave[i as usize]
            }
            Op::Gep(..) => unif.val_wave[i as usize],
            _ => false,
        };
        if !eligible {
            return false;
        }
        // Every SSA operand must be defined outside the loop and dominate `pre`.
        let mut all_inv = true;
        for_each_operand(&inst.op, |v| {
            if let V::Inst(u) = v {
                let db = def_block[u as usize];
                if db == usize::MAX || loop_body.contains(&db) || !tree.dominates(db, pre) {
                    all_inv = false;
                }
            }
        });
        all_inv
    }

    // =========================================================================
    // Pass D2-5: MEMFENCE
    // =========================================================================
    pub(super) fn pass_memfence(&mut self, _ctx: &OptContext) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let tree = self.dominator_tree();
        let reached = self.reached();
        let summary = self.mem_summary(&reached, &effects);
        let mut removed = vec![false; self.insts.len()];
        let mut changed = false;

        // Step 1: Strip read-only resource-class bits from memory-only barriers
        // (mode & BARRIER_SYNC == 0). Never modify execution syncs here.
        if !summary.has_rovs {
            for &b in &tree.order {
                let body = self.blocks[b].body.clone();
                for i in body {
                    let Some(mut mode) = self.fixed_barrier_mode(i) else {
                        continue;
                    };
                    if mode & BARRIER_SYNC != 0 {
                        continue;
                    }
                    let orig = mode;
                    if !summary.has_lds_write {
                        mode &= !BARRIER_TGSM;
                    }
                    if !summary.has_uav_write && !summary.has_uav_read {
                        mode &= !(BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP);
                    }
                    if mode == 0 {
                        removed[i as usize] = true;
                        changed = true;
                    } else if mode != orig {
                        self.set_barrier_mode(i, mode);
                        changed = true;
                    }
                }
            }
        }

        // Step 2: Within straight-line basic blocks, coalesce adjacent
        // memory-only barriers with no intervening memory ops of their classes.
        // Never cross atomics, outputs, discard, ROVs, or external sync.
        for &b in &tree.order {
            let body = self.blocks[b].body.clone();
            // `(inst, mode, is_mem_only)`
            let mut prev: Option<(u32, u32, bool)> = None;
            let mut dirty_mask: u32 = 0;

            for i in body {
                if removed[i as usize] {
                    continue;
                }
                if let Some(mode) = self.fixed_barrier_mode(i) {
                    let is_mem_only = (mode & BARRIER_SYNC) == 0;
                    if is_mem_only {
                        if let Some((prev_i, prev_mode, prev_mem_only)) = prev {
                            let prev_fence = prev_mode & !BARRIER_SYNC;
                            if prev_mem_only
                                && (mode & dirty_mask) == 0
                                && (prev_fence & dirty_mask) == 0
                            {
                                // Neither barrier's memory class was touched between them:
                                // coalesce into `prev_i`.
                                let combined = one_uav_scope(prev_fence | mode);
                                if combined != prev_fence {
                                    self.set_barrier_mode(prev_i, combined);
                                }
                                removed[i as usize] = true;
                                prev = Some((prev_i, combined, true));
                                changed = true;
                                continue;
                            }
                            if (mode & !covers(prev_fence)) == 0 && (mode & dirty_mask) == 0 {
                                // `prev` already fenced all of `mode`'s classes and none
                                // of those classes were accessed since `prev`.
                                removed[i as usize] = true;
                                changed = true;
                                continue;
                            }
                        }
                        prev = Some((i, mode, true));
                        dirty_mask = 0;
                    } else {
                        // Execution sync barrier: never modify/coalesce it, but record
                        // its fence bits so an immediately following redundant
                        // memory-only barrier can be dropped.
                        prev = Some((i, mode, false));
                        dirty_mask = 0;
                    }
                    continue;
                }

                let eff = self.inst_mem_effect(i, &effects);
                if eff.atomic || eff.rov || eff.other_write {
                    // Hard fence boundary: NEVER coalesce across atomics, ROVs,
                    // outputs, or discard.
                    prev = None;
                    dirty_mask = 0;
                    continue;
                }
                if eff.lds_read || eff.lds_write {
                    dirty_mask |= BARRIER_TGSM;
                }
                if eff.uav_read || eff.uav_write || eff.srv_read {
                    dirty_mask |= BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP;
                }
            }
        }

        if changed {
            let repl = vec![None; self.insts.len()];
            self.apply_rewrites(&repl, &removed);
        }
        changed
    }
}

// ---- Data structures ----

#[derive(Default, Clone, Copy)]
struct MemSummary {
    has_lds_write: bool,
    has_uav_read: bool,
    has_uav_write: bool,
    has_rovs: bool,
    has_other_writes: bool,
}

#[derive(Default, Clone, Copy)]
struct InstMemEffect {
    lds_read: bool,
    lds_write: bool,
    uav_read: bool,
    uav_write: bool,
    /// Through a read-only view, which may show memory a writable one does.
    srv_read: bool,
    atomic: bool,
    rov: bool,
    other_write: bool,
}

struct NaturalLoop {
    header: usize,
    latches: Vec<usize>,
    body: HashSet<usize>,
    preheader: Option<usize>,
}

struct Uniformity {
    val_group: Vec<bool>,
    val_wave: Vec<bool>,
    block_div_group: Vec<bool>,
    block_ever_div_group: Vec<bool>,
    block_ever_div_wave: Vec<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct URange {
    bits: u32,
    lo: u64,
    hi: u64,
    known_zeros: u64,
    known_ones: u64,
}

impl URange {
    fn full(bits: u32) -> Self {
        let m = mask(bits);
        Self {
            bits,
            lo: 0,
            hi: m,
            known_zeros: 0,
            known_ones: 0,
        }
    }

    fn constant(bits: u32, k: u64) -> Self {
        let m = mask(bits);
        let k = k & m;
        Self {
            bits,
            lo: k,
            hi: k,
            known_zeros: m & !k,
            known_ones: k,
        }
    }

    fn interval(bits: u32, lo: u64, hi: u64) -> Self {
        let m = mask(bits);
        let lo = lo.min(m);
        let hi = hi.min(m).max(lo);
        Self {
            bits,
            lo,
            hi,
            known_zeros: known_zeros_from_hi(bits, hi),
            known_ones: if lo == hi { lo } else { 0 },
        }
    }

    fn union(self, other: Self) -> Self {
        let lo = self.lo.min(other.lo);
        let hi = self.hi.max(other.hi);
        Self {
            bits: self.bits,
            lo,
            hi,
            known_zeros: (self.known_zeros & other.known_zeros)
                | known_zeros_from_hi(self.bits, hi),
            known_ones: self.known_ones & other.known_ones,
        }
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let lo = self.lo.max(other.lo);
        let hi = self.hi.min(other.hi);
        if lo > hi {
            return None;
        }
        Some(Self {
            bits: self.bits,
            lo,
            hi,
            known_zeros: (self.known_zeros
                | other.known_zeros
                | known_zeros_from_hi(self.bits, hi))
                & mask(self.bits),
            known_ones: (self.known_ones | other.known_ones) & mask(self.bits),
        })
    }
}

fn known_zeros_from_hi(bits: u32, hi: u64) -> u64 {
    let m = mask(bits);
    if hi == 0 {
        return m;
    }
    let lead = hi.leading_zeros();
    let keep = if lead == 0 {
        u64::MAX
    } else {
        u64::MAX >> lead
    };
    m & !keep
}

fn invert_ucmp(p: u8) -> u8 {
    match p {
        pred::EQ => pred::NE,
        pred::NE => pred::EQ,
        pred::IUGT => pred::IULE,
        pred::IULE => pred::IUGT,
        pred::IUGE => pred::IULT,
        pred::IULT => pred::IUGE,
        _ => p,
    }
}

fn swap_ucmp(p: u8) -> u8 {
    match p {
        pred::IUGT => pred::IULT,
        pred::IULT => pred::IUGT,
        pred::IUGE => pred::IULE,
        pred::IULE => pred::IUGE,
        _ => p,
    }
}

fn eval_ucmp_range(p: u8, a: URange, b: URange) -> Option<bool> {
    match p {
        pred::IULT => {
            if a.hi < b.lo {
                Some(true)
            } else if a.lo >= b.hi {
                Some(false)
            } else {
                None
            }
        }
        pred::IULE => {
            if a.hi <= b.lo {
                Some(true)
            } else if a.lo > b.hi {
                Some(false)
            } else {
                None
            }
        }
        pred::IUGT => {
            if a.lo > b.hi {
                Some(true)
            } else if a.hi <= b.lo {
                Some(false)
            } else {
                None
            }
        }
        pred::IUGE => {
            if a.lo >= b.hi {
                Some(true)
            } else if a.hi < b.lo {
                Some(false)
            } else {
                None
            }
        }
        pred::EQ => {
            if a.hi < b.lo || b.hi < a.lo {
                Some(false)
            } else if a.lo == a.hi && b.lo == b.hi && a.lo == b.lo {
                Some(true)
            } else {
                None
            }
        }
        pred::NE => eval_ucmp_range(pred::EQ, a, b).map(|e| !e),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::{Attr, Rmw};
    use super::super::{
        BARRIER, DEAD, DESCHOIST, FACTS, FOLD, LDSRANGE, LOADS, MEMFENCE, REUSE, WAVESPLIT, WIDE,
    };

    const BASE_OPTS: u32 = DEAD | FOLD | REUSE | FACTS | LOADS | WIDE;

    fn compute_ctx(threads: [u32; 3], wave_size: Option<u32>, host_wave: u32) -> OptContext {
        OptContext {
            is_compute: true,
            is_mesh: false,
            threads: Some(threads),
            wave_size,
            host_wave,
            title_lds_dwords: 64,
            legacy_mul: Default::default(),
            total_lds_dwords: 128,
            list_hoist: false,
            list_loops: false,
            nan_halves: false,
        }
    }

    fn base_module() -> (Module, usize) {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        (m, b)
    }

    fn count_barriers(m: &Module) -> usize {
        m.blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter(|&&i| m.fixed_barrier_mode(i).is_some())
            .count()
    }

    #[test]
    fn d2_1_barrier_removes_redundant_and_preserves_lds_dataflow() {
        let (mut m, b) = base_module();
        let i32t = m.int(32);
        let void = m.void();
        let arr = m.array(64, i32t);
        let lds = m.global("lds", arr, 3);
        let bty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(bty);
        let bar = m.function("dx.op.barrier", bty, Some(Attr::NoDuplicate), false);

        let (op80, m_sync, zero, one) = (m.i32(80), m.i32(1 | 8), m.i32(0), m.i32(1));
        let p0 = m.element(b, lds, zero);
        m.store(b, p0, one);
        // Two consecutive barriers with nothing between them -> second is redundant!
        m.call(b, bar, vec![op80, m_sync]);
        m.call(b, bar, vec![op80, m_sync]);
        let v = m.load(b, p0);
        // Barrier after LDS read and before next write must stay!
        m.call(b, bar, vec![op80, m_sync]);
        m.store(b, p0, v);
        m.terminate(b, Term::Ret);

        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.optimise_with(BASE_OPTS | BARRIER, &ctx);
        assert_eq!(
            count_barriers(&m),
            2,
            "redundant barrier gone; dataflow barriers kept"
        );
        m.write();
    }

    #[test]
    fn d2_1_barrier_single_wave_downgrades_sync_to_fence() {
        let (mut m, b) = base_module();
        let i32t = m.int(32);
        let void = m.void();
        let arr = m.array(64, i32t);
        let lds = m.global("lds", arr, 3);
        let bty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(bty);
        let bar = m.function("dx.op.barrier", bty, Some(Attr::NoDuplicate), false);

        let (op80, m_sync, zero, one) = (m.i32(80), m.i32(1 | 8), m.i32(0), m.i32(1));
        let p0 = m.element(b, lds, zero);
        m.store(b, p0, one);
        m.call(b, bar, vec![op80, m_sync]);
        let v = m.load(b, p0);
        m.store(b, p0, v);
        m.terminate(b, Term::Ret);

        // 32-thread group on 32-lane wave with no divergence -> SYNC downgraded to TGSM fence.
        let ctx = compute_ctx([32, 1, 1], Some(32), 32);
        m.optimise_with(BASE_OPTS | BARRIER, &ctx);
        let modes: Vec<u32> = m.blocks[b]
            .body
            .iter()
            .filter_map(|&i| m.fixed_barrier_mode(i))
            .collect();
        assert_eq!(modes, [BARRIER_TGSM]);
        m.write();
    }

    fn barrier_modes_before_uav_read(mode: u32, passes: u32) -> Vec<u32> {
        let (mut m, b) = base_module();
        let i32t = m.int(32);
        let void = m.void();
        let arr = m.array(64, i32t);
        let lds = m.global("lds", arr, 3);
        let bty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(bty);
        let bar = m.function("dx.op.barrier", bty, Some(Attr::NoDuplicate), false);
        let rty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(rty);
        let uav_load = m.function("dx.op.bufferLoad.i32", rty, Some(Attr::ReadOnly), false);

        let (op80, fence, zero, one) = (m.i32(80), m.i32(mode), m.i32(0), m.i32(1));
        let p0 = m.element(b, lds, zero);
        m.store(b, p0, one);
        m.call(b, bar, vec![op80, fence]);
        let seen = m.call(b, uav_load, vec![zero, zero]);
        let p1 = m.element(b, lds, one);
        m.store(b, p1, seen);
        m.terminate(b, Term::Ret);

        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.optimise_with(BASE_OPTS | passes, &ctx);
        let modes = m.blocks[b].body.iter().filter_map(|&i| m.fixed_barrier_mode(i)).collect();
        m.write();
        modes
    }

    #[test]
    fn d2_1_barrier_keeps_uav_fence_before_uav_reads_without_uav_writes() {
        let mode = BARRIER_SYNC | BARRIER_TGSM | BARRIER_UAV_GLOBAL;
        assert_eq!(barrier_modes_before_uav_read(mode, BARRIER), [mode]);
    }

    #[test]
    fn memory_only_uav_fence_before_uav_reads_survives_without_uav_writes() {
        for passes in [BARRIER, MEMFENCE, BARRIER | MEMFENCE] {
            assert_eq!(barrier_modes_before_uav_read(BARRIER_UAV_GLOBAL, passes), [BARRIER_UAV_GLOBAL]);
        }
    }

    #[test]
    fn d2_2_ldsrange_eliminates_proven_bounds_check_and_keeps_dynamic() {
        let (mut m, b) = base_module();
        let i32t = m.int(32);
        let arr = m.array(64, i32t);
        let lds = m.global("lds", arr, 3);
        let fty = m.func_ty(i32t, vec![i32t]);
        m.ptr(fty);
        let flat = m.function(
            "dx.op.flattenedThreadIdInGroup.i32",
            fty,
            Some(Attr::ReadNone),
            false,
        );
        let rty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(rty);
        let dyn_load = m.function("dx.op.bufferLoad.i32", rty, Some(Attr::ReadOnly), false);

        // Proven in-bounds: tid in [0, 63] -> (tid << 2) >> 2 in [0, 63] < 64.
        let op96 = m.i32(96);
        let tid = m.call(b, flat, vec![op96]);
        let two = m.i32(2);
        let byte_off = m.bin(b, Bin::Shl, tid, two);
        let idx = m.bin(b, Bin::LShr, byte_off, two);
        let limit = m.i32(64);
        let last = m.i32(63);
        let inside = m.cmp(b, pred::IULT, idx, limit);
        let clamped = m.select(b, inside, idx, last);
        let p = m.element(b, lds, clamped);
        let loaded = m.load(b, p);
        let zero = m.i32(0);
        let guarded_read = m.select(b, inside, loaded, zero);

        // Unproven dynamic index: MUST keep clamp!
        let dyn_idx = m.call(b, dyn_load, vec![zero, zero]);
        let dyn_in = m.cmp(b, pred::IULT, dyn_idx, limit);
        let dyn_clamped = m.select(b, dyn_in, dyn_idx, last);
        let p2 = m.element(b, lds, dyn_clamped);
        m.store(b, p2, guarded_read);
        m.terminate(b, Term::Ret);

        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.optimise_with(BASE_OPTS | LDSRANGE, &ctx);

        let cmps = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Cmp(..)))
            .count();
        let selects = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Select(..)))
            .count();
        assert_eq!(
            cmps, 1,
            "proven LDS bounds check removed; dynamic check preserved"
        );
        assert_eq!(
            selects, 1,
            "proven clamp & zero-select removed; dynamic clamp preserved"
        );
        m.write();
    }

    #[test]
    fn wavesplit_matches_wave_any_by_name_and_opcode() {
        for (name, code, fold) in [
            ("dx.op.waveAnyTrue", 113, true),
            ("dx.op.waveAnyTrue", 114, false),
            ("dx.op.waveAllTrue", 114, false),
        ] {
            let (mut m, b) = base_module();
            let (i32t, i1t) = (m.int(32), m.int(1));
            let ty = m.func_ty(i1t, vec![i32t, i1t]);
            m.ptr(ty);
            let vote = m.function(name, ty, Some(Attr::NoUnwind), false);
            let (op, yes) = (m.i32(code), m.bool(true));
            let v = m.call(b, vote, vec![op, yes]);
            let (a, z) = (m.new_block(), m.new_block());
            m.terminate(b, Term::CondBr(v, a, z));
            m.terminate(a, Term::Ret);
            m.terminate(z, Term::Ret);
            let ctx = compute_ctx([64, 1, 1], Some(32), 32);
            m.optimise_with(WAVESPLIT, &ctx);
            let Some(Term::CondBr(result, ..)) = m.blocks[b].term else { unreachable!() };
            assert_eq!(result, if fold { yes } else { v }, "{name} {code}");
        }
    }

    #[test]
    fn d2_3_wavesplit_folds_uniform_readfirstlane_and_preserves_nonuniform() {
        let (mut m, b) = base_module();
        let i32t = m.int(32);
        let arr = m.array(64, i32t);
        let lds = m.global("lds", arr, 3);
        let gid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(gid_ty);
        let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
        let rfl_fn = m.function(
            "dx.op.waveReadLaneFirst.i32",
            gid_ty,
            Some(Attr::NoUnwind),
            false,
        );
        let tid_ty = m.func_ty(i32t, vec![i32t]);
        m.ptr(tid_ty);
        let tid_fn = m.function(
            "dx.op.flattenedThreadIdInGroup.i32",
            tid_ty,
            Some(Attr::ReadNone),
            false,
        );

        let (op94, op96, op118, zero, one) = (m.i32(94), m.i32(96), m.i32(118), m.i32(0), m.i32(1));
        let gid = m.call(b, gid_fn, vec![op94, zero]);
        let uniform_expr = m.bin(b, Bin::Add, gid, one);
        let rfl_uniform = m.call(b, rfl_fn, vec![op118, uniform_expr]);

        let tid = m.call(b, tid_fn, vec![op96]);
        let rfl_nonuniform = m.call(b, rfl_fn, vec![op118, tid]);

        let p0 = m.element(b, lds, zero);
        let p1 = m.element(b, lds, one);
        m.store(b, p0, rfl_uniform);
        m.store(b, p1, rfl_nonuniform);
        m.terminate(b, Term::Ret);

        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.optimise_with(BASE_OPTS | WAVESPLIT, &ctx);

        let rfl_left = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| {
                matches!(m.insts[i as usize].op, Op::Call(f, _) if m.dx_name(f).starts_with("waveReadLaneFirst"))
            })
            .count();
        assert_eq!(
            rfl_left, 1,
            "uniform readfirstlane folded; non-uniform kept"
        );
        m.write();
    }

    #[test]
    fn d2_3_wavesplit_eliminates_uniform_split_exchange() {
        let (mut m, b) = base_module();
        let i32t = m.int(32);
        let void = m.void();
        let arr = m.array(128, i32t);
        let lds = m.global("lds", arr, 3);
        let bty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(bty);
        let bar = m.function("dx.op.barrier", bty, Some(Attr::NoDuplicate), false);
        let gid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(gid_ty);
        let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
        let tid_ty = m.func_ty(i32t, vec![i32t]);
        m.ptr(tid_ty);
        let tid_fn = m.function(
            "dx.op.flattenedThreadIdInGroup.i32",
            tid_ty,
            Some(Attr::ReadNone),
            false,
        );

        let (op80, m9, op94, op96) = (m.i32(80), m.i32(9), m.i32(94), m.i32(96));
        let (zero, one, five, six, slot) = (m.i32(0), m.i32(1), m.i32(5), m.i32(6), m.i32(64));
        let tid = m.call(b, tid_fn, vec![op96]);
        let wave = m.bin(b, Bin::LShr, tid, six);
        let twice = m.bin(b, Bin::Shl, wave, one);
        let pair = m.bin(b, Bin::Add, slot, twice);
        let half = m.bin(b, Bin::LShr, tid, five);
        let idx = m.bin(b, Bin::Add, pair, half);
        let mine = m.call(b, gid_fn, vec![op94, zero]);
        let p_st = m.element(b, lds, idx);
        m.store(b, p_st, mine);
        m.call(b, bar, vec![op80, m9]);
        let k1 = m.bin(b, Bin::Add, pair, one);
        let p0 = m.element(b, lds, pair);
        let p1 = m.element(b, lds, k1);
        let lo = m.load(b, p0);
        let hi = m.load(b, p1);
        m.call(b, bar, vec![op80, m9]);
        let sum = m.bin(b, Bin::Add, lo, hi);
        let out_p = m.element(b, lds, zero);
        m.store(b, out_p, sum);
        m.terminate(b, Term::Ret);

        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.optimise_with(BASE_OPTS | WAVESPLIT, &ctx);
        assert_eq!(
            count_barriers(&m),
            0,
            "uniform exchange barriers eliminated"
        );
        m.write();
    }

    #[test]
    fn d2_3_wavesplit_keeps_an_exchange_of_a_first_lane_read_that_left_a_divergent_loop() {
        let (mut m, entry) = base_module();
        let i32t = m.int(32);
        let void = m.void();
        let arr = m.array(128, i32t);
        let lds = m.global("lds", arr, 3);
        let bty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(bty);
        let bar = m.function("dx.op.barrier", bty, Some(Attr::NoDuplicate), false);
        let rfl_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(rfl_ty);
        let rfl_fn = m.function("dx.op.waveReadLaneFirst.i32", rfl_ty, Some(Attr::NoUnwind), false);
        let tid_ty = m.func_ty(i32t, vec![i32t]);
        m.ptr(tid_ty);
        let tid_fn = m.function(
            "dx.op.flattenedThreadIdInGroup.i32",
            tid_ty,
            Some(Attr::ReadNone),
            false,
        );

        let (op80, m9, op96, op118) = (m.i32(80), m.i32(9), m.i32(96), m.i32(118));
        let (zero, one, five, six, slot) = (m.i32(0), m.i32(1), m.i32(5), m.i32(6), m.i32(64));
        let tid = m.call(entry, tid_fn, vec![op96]);
        let body = m.new_block();
        let exit = m.new_block();
        m.terminate(entry, Term::Br(body));
        let i = m.phi(body, i32t);
        let first = m.call(body, rfl_fn, vec![op118, tid]);
        let mine = m.call(body, rfl_fn, vec![op118, first]);
        let next = m.bin(body, Bin::Add, i, one);
        let more = m.cmp(body, pred::IULT, i, tid);
        m.terminate(body, Term::CondBr(more, body, exit));
        m.set_phi(i, vec![(zero, entry), (next, body)]);
        let wave = m.bin(exit, Bin::LShr, tid, six);
        let twice = m.bin(exit, Bin::Shl, wave, one);
        let pair = m.bin(exit, Bin::Add, slot, twice);
        let half = m.bin(exit, Bin::LShr, tid, five);
        let idx = m.bin(exit, Bin::Add, pair, half);
        let p_st = m.element(exit, lds, idx);
        m.store(exit, p_st, mine);
        m.call(exit, bar, vec![op80, m9]);
        let k1 = m.bin(exit, Bin::Add, pair, one);
        let p0 = m.element(exit, lds, pair);
        let p1 = m.element(exit, lds, k1);
        let lo = m.load(exit, p0);
        let hi = m.load(exit, p1);
        m.call(exit, bar, vec![op80, m9]);
        let sum = m.bin(exit, Bin::Add, lo, hi);
        let out_p = m.element(exit, lds, zero);
        m.store(exit, out_p, sum);
        m.terminate(exit, Term::Ret);

        let ctx = compute_ctx([32, 1, 1], Some(32), 32);
        m.pass_wavesplit(&ctx);
        assert_eq!(count_barriers(&m), 2);
        m.write();
    }

    /// Whether a loop of `pad` more instructions, with 30 values live into it, had its
    /// handle of a constant slot, of a computed one and of a non-uniform one, and a
    /// shift nothing but the loop's sum reads, made before it.
    fn deschoisted(pad: usize) -> [bool; 4] {
        let (mut m, pre) = base_module();
        let i32t = m.int(32);
        let i1t = m.int(1);
        let fty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(fty);
        let pure = m.function("dx.op.pure.i32", fty, Some(Attr::ReadNone), false);
        let reads = m.function("dx.op.bufferLoad.i32", fty, Some(Attr::ReadOnly), false);
        let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
        m.ptr(heap_ty);
        let heap = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
        let gid_fn = m.function("dx.op.groupId.i32", fty, Some(Attr::ReadNone), false);
        let (zero, one, three, limit, op218, no) =
            (m.i32(0), m.i32(1), m.i32(3), m.i32(4), m.i32(218), m.bool(false));
        let yes = m.bool(true);
        let op94 = m.i32(DXOP_GROUP_ID as u32);
        let gid = m.call(pre, gid_fn, vec![op94, zero]);
        let live: Vec<V> = (0..30)
            .map(|k| {
                let k = m.i32(k);
                m.call(pre, reads, vec![gid, k])
            })
            .collect();
        let head = m.new_block();
        let exit = m.new_block();
        m.terminate(pre, Term::Br(head));
        let iv = m.phi(head, i32t);
        let acc = m.phi(head, i32t);
        let constant = m.call(head, heap, vec![op218, zero, no, no]);
        let slot = m.bin(head, Bin::Add, gid, three);
        let computed = m.call(head, heap, vec![op218, slot, no, no]);
        let divergent = m.call(head, heap, vec![op218, live[0], no, yes]);
        let mut t = m.call(head, pure, vec![acc, constant]);
        for v in live.iter().copied().chain([computed, divergent]) {
            t = m.call(head, pure, vec![t, v]);
        }
        let orphan = m.bin(head, Bin::Shl, gid, one);
        t = m.bin(head, Bin::Xor, t, orphan);
        for _ in 0..pad {
            t = m.bin(head, Bin::Xor, t, iv);
        }
        let next = m.bin(head, Bin::Add, iv, one);
        m.set_phi(iv, vec![(zero, pre), (next, head)]);
        m.set_phi(acc, vec![(zero, pre), (t, head)]);
        let cont = m.cmp(head, pred::IULT, next, limit);
        m.terminate(head, Term::CondBr(cont, head, exit));
        m.terminate(exit, Term::Ret);
        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.deschoist_loops(&ctx);
        [constant, computed, divergent, orphan].map(|v| matches!(v, V::Inst(u) if m.blocks[pre].body.contains(&u)))
    }

    #[test]
    fn deschoist_leaves_a_crowded_mega_loop_alone() {
        assert_eq!(deschoisted(0), [true; 4]);
        assert_eq!(deschoisted(600), [true; 4]);
        assert_eq!(deschoisted(MEGA_LOOP_INSTS), [false; 4]);
    }

    #[test]
    fn d2_4_deschoist_hoists_loop_invariant_handle_and_merges_srv_loads() {
        let (mut m, pre) = base_module();
        let i32t = m.int(32);
        let i8t = m.int(8);
        let f32t = m.float();
        let i1t = m.int(1);
        let i8p = m.ptr(i8t);
        let handle_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let res_ret = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);

        let ch_ty = m.func_ty(handle_ty, vec![i32t, i32t, i1t, i1t]);
        m.ptr(ch_ty);
        let ch_fn = m.function(
            "dx.op.createHandleFromHeap",
            ch_ty,
            Some(Attr::ReadNone),
            false,
        );
        let ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
        m.ptr(ann_ty);
        let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
        let load_ty = m.func_ty(res_ret, vec![i32t, handle_ty, i32t, i32t, i8t, i32t]);
        m.ptr(load_ty);
        let load_fn = m.function(
            "dx.op.rawBufferLoad.f32",
            load_ty,
            Some(Attr::ReadOnly),
            false,
        );
        let arr = m.array(64, f32t);
        let lds = m.global("lds", arr, 3);

        let head = m.new_block();
        let exit = m.new_block();
        let (zero, one, four, eight) = (m.i32(0), m.i32(1), m.i32(4), m.i32(8));
        m.terminate(pre, Term::Br(head));

        let iv = m.phi(head, i32t);
        // Loop-invariant heap handle + annotation inside the loop header.
        let op218 = m.i32(218);
        let no = m.bool(false);
        let h_raw = m.call(head, ch_fn, vec![op218, zero, no, no]);
        let op216 = m.i32(216);
        let k11 = m.i32(11);
        let props = m.aggregate(props_ty, &[k11, zero]);
        let h = m.call(head, ann_fn, vec![op216, h_raw, props]);
        // Two adjacent scalar SRV loads at constant byte offsets 0 and 4.
        let op139 = m.i32(139);
        let undef = m.undef(i32t);
        let mask1 = m.i8(1);
        let l0 = m.call(head, load_fn, vec![op139, h, zero, undef, mask1, four]);
        let l1 = m.call(head, load_fn, vec![op139, h, four, undef, mask1, four]);
        let x0 = m.extract(head, l0, 0);
        let x1 = m.extract(head, l1, 0);
        let sum = m.bin(head, Bin::Add, x0, x1);
        let ptr = m.element(head, lds, iv);
        m.store(head, ptr, sum);
        let next = m.bin(head, Bin::Add, iv, one);
        let cont = m.cmp(head, pred::IULT, next, eight);
        m.terminate(head, Term::CondBr(cont, head, exit));
        m.set_phi(iv, vec![(zero, pre), (next, head)]);
        m.terminate(exit, Term::Ret);

        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.optimise_with(BASE_OPTS | DESCHOIST, &ctx);

        // Handle + annotation should now live in `pre`, not `head`.
        let pre_handles = m.blocks[pre]
            .body
            .iter()
            .filter(|&&i| {
                matches!(m.insts[i as usize].op, Op::Call(f, _) if m.dx_name(f) == "createHandleFromHeap" || m.dx_name(f) == "annotateHandle")
            })
            .count();
        assert_eq!(
            pre_handles, 2,
            "invariant handle + annotation hoisted to preheader"
        );

        let head_loads = m.blocks[head]
            .body
            .iter()
            .filter(|&&i| {
                matches!(m.insts[i as usize].op, Op::Call(f, _) if m.dx_name(f) == "rawBufferLoad.f32")
            })
            .count();
        assert_eq!(
            head_loads, 1,
            "two adjacent scalar SRV loads merged into one"
        );
        m.write();
    }

    #[test]
    fn d2_5_memfence_coalesces_adjacent_and_never_crosses_atomics() {
        let (mut m, b) = base_module();
        let i32t = m.int(32);
        let void = m.void();
        let arr = m.array(64, i32t);
        let lds = m.global("lds", arr, 3);
        let bty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(bty);
        let bar = m.function("dx.op.barrier", bty, Some(Attr::NoDuplicate), false);

        let (op80, m_tgsm, m_uav, zero, one) = (m.i32(80), m.i32(8), m.i32(2), m.i32(0), m.i32(1));
        let p0 = m.element(b, lds, zero);
        m.store(b, p0, one);
        // Adjacent memory-only barriers: UAV fence stripped (no UAV writes in shader),
        // and duplicate TGSM fences coalesce into one!
        m.call(b, bar, vec![op80, m_uav]);
        m.call(b, bar, vec![op80, m_tgsm]);
        m.call(b, bar, vec![op80, m_tgsm]);
        // Atomic boundary: fence after atomic MUST NOT coalesce with fence before atomic!
        let _ = m.atomic(b, Rmw::Add, p0, one);
        m.call(b, bar, vec![op80, m_tgsm]);
        m.terminate(b, Term::Ret);

        let ctx = compute_ctx([64, 1, 1], Some(32), 32);
        m.optimise_with(FOLD | DEAD | MEMFENCE, &ctx);
        assert_eq!(
            count_barriers(&m),
            2,
            "UAV fence removed, duplicate TGSM coalesced, post-atomic fence kept"
        );
        m.write();
    }

    #[test]
    fn d2_1_strips_uav_fence_on_barrier_before_exit_only_uav_store() {
        let (mut m, entry) = base_module();
        let i32t = m.int(32);
        let i8t = m.int(8);
        let i8p = m.ptr(i8t);
        let voidt = m.void();
        let handle_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let bar_ty = m.func_ty(voidt, vec![i32t, i32t]);
        m.ptr(bar_ty);
        let bar_fn = m.function("dx.op.barrier", bar_ty, Some(Attr::NoDuplicate), false);
        let ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
        m.ptr(ann_ty);
        let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
        let st_ty = m.func_ty(voidt, vec![i32t, handle_ty, i32t, i32t, i32t, i32t, i32t, i32t, i8t, i32t]);
        m.ptr(st_ty);
        let st_fn = m.function("dx.op.rawBufferStore.i32", st_ty, None, false);

        let arr = m.array(4, i32t);
        let lds = m.global("lds", arr, 3);
        let (zero, four, k11, k80, k140, k216) = (
            m.i32(0),
            m.i32(4),
            m.i32(11),
            m.i32(80),
            m.i32(140),
            m.i32(216),
        );
        let (k_uav_kind, mask1, undef_h, undef_i) = (
            m.i32(0x100b),
            m.i8(1),
            m.undef(handle_ty),
            m.undef(i32t),
        );
        let p0 = m.element(entry, lds, zero);
        m.store(entry, p0, zero);
        let bar = m.call(entry, bar_fn, vec![k80, k11]);
        let _ld = m.load(entry, p0);
        // Exit-only UAV store AFTER the barrier.
        let props = m.aggregate(props_ty, &[k_uav_kind, zero]);
        let h = m.call(entry, ann_fn, vec![k216, undef_h, props]);
        m.call(entry, st_fn, vec![k140, h, zero, undef_i, zero, undef_i, undef_i, undef_i, mask1, four]);
        m.terminate(entry, Term::Ret);

        let ctx = compute_ctx([256, 1, 1], Some(32), 32);
        assert!(m.pass_barrier(&ctx));
        let V::Inst(bi) = bar else { unreachable!() };
        assert_eq!(m.fixed_barrier_mode(bi), Some(BARRIER_SYNC | BARRIER_TGSM));
        m.write();
    }

    #[test]
    fn desccse_deduplicates_dominating_handle_pairs_and_keeps_distinct_nonuniform_and_props() {
        let (mut m, entry) = base_module();
        let i32t = m.int(32);
        let i1t = m.int(1);
        let voidt = m.void();
        let i8t = m.int(8);
        let i8p = m.ptr(i8t);
        let handle_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let then_b = m.new_block();

        let heap_ty = m.func_ty(handle_ty, vec![i32t, i32t, i1t, i1t]);
        m.ptr(heap_ty);
        let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
        let ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
        m.ptr(ann_ty);
        let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
        let sink_ty = m.func_ty(voidt, vec![handle_ty]);
        m.ptr(sink_ty);
        let sink_fn = m.function("sink", sink_ty, None, false);

        let k216 = m.i32(216);
        let k218 = m.i32(218);
        let idx = m.i32(42);
        let f_false = m.bool(false);
        let f_true = m.bool(true);
        let (k0, k2, k11) = (m.i32(0), m.i32(2), m.i32(11));
        let props_a = m.aggregate(props_ty, &[k2, k0]);
        let props_b = m.aggregate(props_ty, &[k11, k0]);

        // First pair in entry: uniform index 42, props_a.
        let h1 = m.call(entry, heap_fn, vec![k218, idx, f_false, f_false]);
        let a1 = m.call(entry, ann_fn, vec![k216, h1, props_a]);
        m.call(entry, sink_fn, vec![a1]);
        // Duplicate pair in same block -> MUST be deduplicated to (h1, a1).
        let h2 = m.call(entry, heap_fn, vec![k218, idx, f_false, f_false]);
        let a2 = m.call(entry, ann_fn, vec![k216, h2, props_a]);
        m.call(entry, sink_fn, vec![a2]);
        // Same index but nonuniform=true -> MUST NOT merge with h1.
        let h_nu = m.call(entry, heap_fn, vec![k218, idx, f_false, f_true]);
        let a_nu = m.call(entry, ann_fn, vec![k216, h_nu, props_a]);
        m.call(entry, sink_fn, vec![a_nu]);
        // Same h1 but different props_b -> MUST NOT merge annotateHandle.
        let a_diff_props = m.call(entry, ann_fn, vec![k216, h1, props_b]);
        m.call(entry, sink_fn, vec![a_diff_props]);
        m.terminate(entry, Term::Br(then_b));

        // Dominated child block repeats (h1, a1) -> MUST deduplicate across immediate dominator.
        let h3 = m.call(then_b, heap_fn, vec![k218, idx, f_false, f_false]);
        let a3 = m.call(then_b, ann_fn, vec![k216, h3, props_a]);
        m.call(then_b, sink_fn, vec![a3]);
        m.terminate(then_b, Term::Ret);

        let ctx = OptContext::default();
        assert!(m.pass_deschoist(&ctx));

        let count_calls = |name: &str| -> usize {
            m.blocks
                .iter()
                .flat_map(|b| b.body.iter())
                .filter(|&&i| matches!(m.insts[i as usize].op, Op::Call(f, _) if m.dx_name(f) == name))
                .count()
        };
        // Only h1 + h_nu should remain (h2 and h3 eliminated).
        assert_eq!(count_calls("createHandleFromHeap"), 2);
        // Only a1 + a_nu + a_diff_props should remain (a2 and a3 eliminated).
        assert_eq!(count_calls("annotateHandle"), 3);
        m.write();
    }
}
