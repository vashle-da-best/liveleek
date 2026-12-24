use super::{HostShader, container, shader::Shader};
use crate::{Container, FourCC, HwStage, ShaderError};
use std::{cell::RefCell, collections::HashSet};

type Semantics = HashSet<(String, u32)>;
thread_local! { static CONSUMER: RefCell<Option<Semantics>> = const { RefCell::new(None) }; }

fn footprint(dxil: &[u8]) -> Option<u64> {
    let container = Container::parse(dxil).ok()?;
    let info = container.part(FourCC::PSV0)?.data;
    let count = |offset| {
        Some(
            u64::from(u16::from_le_bytes(
                info.get(offset..offset + 2)?.try_into().ok()?,
            ))
            .next_multiple_of(32),
        )
    };
    let components = |tag| -> Option<u64> {
        let Some(part) = container.part(tag) else {
            return Some(0);
        };
        let elements = crate::dxbc::u32_at(part.data, 0).ok()? as usize;
        let start = crate::dxbc::u32_at(part.data, 4).ok()? as usize;
        let entries = part.data.get(start..)?.get(..elements.checked_mul(32)?)?;
        Some(
            entries
                .chunks_exact(32)
                .map(|entry| u64::from((entry[24] & 15).count_ones()))
                .sum(),
        )
    };
    Some(4 * (count(16)? * components(FourCC::OSG1)? + count(18)? * components(FourCC::PSG1)?))
}

pub(super) fn prune(shader: &mut Shader) -> Result<(), ShaderError> {
    CONSUMER.with_borrow(|consumer| {
        let Some(consumer) = consumer else {
            return Ok(());
        };
        let pixel = shader.pixel;
        let elements = if pixel {
            &mut shader.inputs
        } else {
            &mut shader.outputs
        };
        let keep: Vec<_> = elements
            .iter()
            .map(|element| {
                element.kind != 0
                    || consumer.contains(&(element.name.to_ascii_lowercase(), element.index))
            })
            .collect();
        if !shader.m.prune_signature(&keep, pixel) {
            return Err(ShaderError::Unsupported {
                offset: 0,
                what: "a linked pixel input still read by the shader",
            });
        }
        let mut flags = keep.into_iter();
        elements.retain(|_| flags.next().unwrap());
        Ok(())
    })
}

/// The attributes a pipeline's pixel program reads (none without one): what its first stage
/// need write beside the system values. A driver keeps the others: NVIDIA's makes the same code
/// for an output nobody reads as for one that is read.
pub struct PixelReads(Semantics);

impl PixelReads {
    pub fn of(pixel: Option<&HostShader>) -> Result<Self, ShaderError> {
        let mut reads = Semantics::new();
        if let Some(shader) = pixel {
            if shader.stage != HwStage::Ps {
                return Err(ShaderError::Malformed(
                    "mesh consumer is not a pixel shader",
                ));
            }
            let container = Container::parse(&shader.dxil)?;
            let part = container
                .part(FourCC::ISG1)
                .ok_or(ShaderError::Malformed("no pixel input signature"))?;
            let start = crate::dxbc::u32_at(part.data, 4)? as usize;
            for (index, element) in super::signature(part.data)?.into_iter().enumerate() {
                if part.data[start + 32 * index + 25] != 0 {
                    reads.insert((element.name.to_ascii_lowercase(), element.index));
                }
            }
        }
        Ok(Self(reads))
    }

    /// Names the set, for a kept translation made with it.
    pub fn key(&self) -> [u8; 32] {
        let mut sorted: Vec<_> = self.0.iter().collect();
        sorted.sort_unstable();
        let mut hash = blake3::Hasher::new();
        for (name, index) in sorted {
            hash.update(name.as_bytes());
            hash.update(&[0]);
            hash.update(&index.to_le_bytes());
        }
        *hash.finalize().as_bytes()
    }

    /// Whether `stage` has an attribute the pixel program does not read: an output of a first
    /// stage, or an input the pixel program names all the same.
    pub fn spares(&self, stage: &HostShader) -> Result<bool, ShaderError> {
        let container = Container::parse(&stage.dxil)?;
        let tag = if stage.stage == HwStage::Ps { FourCC::ISG1 } else { FourCC::OSG1 };
        let Some(part) = container.part(tag) else {
            return Ok(false);
        };
        let elements = super::signature(part.data)?;
        Ok(elements.into_iter().any(|e| e.kind == 0 && !self.0.contains(&(e.name.to_ascii_lowercase(), e.index))))
    }

    /// The translation of `source`, a stage of the pipeline, without the attributes the pixel
    /// program does not read (`lists`: as [`super::translate_with_lists`]). What it binds is as
    /// in the translation with all of them ([`same_bindings`] says so).
    pub fn translate(&self, source: &[u8], lists: bool) -> Result<HostShader, ShaderError> {
        self.reading(|| if lists { super::translate_with_lists(source) } else { super::translate(source) })
    }

    fn reading<R>(&self, f: impl FnOnce() -> R) -> R {
        struct Restore(Option<Semantics>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CONSUMER.replace(self.0.take());
            }
        }
        let _restore = Restore(CONSUMER.replace(Some(self.0.clone())));
        f()
    }
}

/// The host code of `linked` if it binds what `original` binds.
pub fn same_bindings(mut linked: HostShader, original: &HostShader) -> Result<Vec<u8>, ShaderError> {
    let bytes = std::mem::take(&mut linked.dxil);
    linked.dxil.clone_from(&original.dxil);
    if &linked != original {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "linked shader bindings changed",
        });
    }
    Ok(bytes)
}

pub type LinkedMeshStages = (Vec<u8>, Option<Vec<u8>>);

pub fn link_mesh_pipeline(
    mesh: (&[u8], &HostShader),
    pixel: Option<(&[u8], &HostShader)>,
    quad: bool,
) -> Result<Option<LinkedMeshStages>, ShaderError> {
    if mesh.1.stage != HwStage::Ms
        || footprint(&mesh.1.dxil).is_none_or(|bytes| bytes <= container::MESH_OUTPUT_LIMIT)
    {
        return Ok(None);
    }
    let reads = PixelReads::of(pixel.map(|(_, shader)| shader))?;
    let stage = |(source, original): (&[u8], &HostShader)| -> Result<Vec<u8>, ShaderError> {
        let linked = reads.reading(|| {
            if quad && original.stage == HwStage::Ps {
                super::translate_quad_masked(source)
            } else {
                super::translate(source)
            }
        })?;
        same_bindings(linked, original)
    };
    let mesh = stage(mesh)?;
    if footprint(&mesh).is_none_or(|bytes| bytes > container::MESH_OUTPUT_LIMIT) {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "mesh outputs consumed by this pipeline exceed 32 KiB",
        });
    }
    Ok(Some((mesh, pixel.map(stage).transpose()?)))
}

#[cfg(all(test, windows))]
mod linked_tests {
    use super::super::{bitcode::{Attr, Term, pred}, container::SigElement, shader::Shader, signature};
    use super::{PixelReads, prune, same_bindings};
    use crate::emit::HostShader;
    use crate::{Container, FourCC, HwStage};

    fn element(name: &str, index: u32, kind: u8, row: u32, usage: u8) -> SigElement {
        SigElement {
            name: name.into(),
            index,
            kind,
            comp: 9,
            interp: if kind == 3 { 4 } else { 2 },
            row: Some(row),
            col: 0,
            cols: 4,
            usage,
            half: false,
        }
    }

    fn host(stage: HwStage, dxil: Vec<u8>) -> HostShader {
        let mut shader = crate::emit::host::stub_ps();
        (shader.stage, shader.dxil) = (stage, dxil);
        shader
    }

    fn number(e: &SigElement, col: u8) -> f32 {
        e.row.unwrap() as f32 * 8.0 + f32::from(col)
    }

    /// A program with these elements: a vertex program that writes all of them, or a pixel
    /// program that reads those with a `usage`.
    fn program(pixel: bool, elements: &[SigElement], reads: Option<&PixelReads>) -> HostShader {
        let mut s = Shader::new(pixel);
        let b = s.entry;
        let (zero, undef) = (s.m.i32(0), s.m.undef(s.t.i32));
        // One triangle over the whole target; an attribute's number tells its row and column.
        let corner = (!pixel).then(|| {
            let x = s.m.i8(0);
            let vertex = s.op(b, "loadInput.i32", Attr::ReadNone, s.t.i32, 4, &[zero, zero, x, undef]);
            [1, 2].map(|n| {
                let n = s.m.i32(n);
                let far = s.m.cmp(b, pred::EQ, vertex, n);
                let [three, less] = [3.0f32, -1.0].map(|x| s.m.f32(x.to_bits()));
                s.m.select(b, far, three, less)
            })
        });
        let mut target = [s.m.f32(0); 4];
        for (id, e) in elements.iter().enumerate() {
            for col in 0..4u8 {
                let (id, column) = (s.m.i32(id as u32), s.m.i8(col));
                if let Some(corner) = corner {
                    let x = match (e.kind, col) {
                        (3, 0 | 1) => corner[usize::from(col)],
                        (3, _) => s.m.f32(1.0f32.to_bits()),
                        _ => s.m.f32(number(e, col).to_bits()),
                    };
                    s.op(b, "storeOutput.f32", Attr::NoUnwind, s.t.void, 5, &[id, zero, column, x]);
                } else if e.usage & 1 << col != 0 {
                    target[usize::from(col)] = s.op(b, "loadInput.f32", Attr::ReadNone, s.t.f32, 4, &[id, zero, column, undef]);
                }
            }
        }
        if pixel {
            for (col, x) in target.into_iter().enumerate() {
                let column = s.m.i8(col as u8);
                s.op(b, "storeOutput.f32", Attr::NoUnwind, s.t.void, 5, &[zero, zero, column, x]);
            }
            s.inputs = elements.to_vec();
            s.outputs = vec![SigElement { interp: 0, usage: 15, ..element("SV_Target", 0, 16, 0, 15) }];
        } else {
            s.inputs = vec![SigElement { comp: 5, cols: 1, interp: 0, ..element("SV_VertexID", 0, 1, 0, 1) }];
            s.outputs = elements.iter().map(|e| SigElement { usage: 15, ..e.clone() }).collect();
        }
        s.m.terminate(b, Term::Ret);
        match reads {
            Some(reads) => reads.reading(|| prune(&mut s)).unwrap(),
            None => prune(&mut s).unwrap(),
        }
        host(if pixel { HwStage::Ps } else { HwStage::Vs }, s.finish())
    }

    fn hosts() -> Vec<(crate::emit::host::Host, bool)> {
        [false, true].into_iter().filter_map(|warp| Some((crate::emit::host::Host::on(warp).ok()?, warp))).collect()
    }

    /// The pixel of a target of 1 x 1 that `vs` and `ps` draw a triangle over.
    fn drawn(host: &crate::emit::host::Host, vs: &HostShader, ps: &HostShader) -> [f32; 4] {
        use windows::Win32::Graphics::{Direct3D::*, Direct3D12::*, Dxgi::Common::*};
        use windows::core::Interface;
        let (root, pso) = host.pipeline(vs, ps).unwrap();
        let device = &host.device;
        let make = |heap, buffer: bool| {
            let mut made: Option<ID3D12Resource> = None;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: if buffer { D3D12_RESOURCE_DIMENSION_BUFFER } else { D3D12_RESOURCE_DIMENSION_TEXTURE2D },
                Width: if buffer { 256 } else { 1 },
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: if buffer { DXGI_FORMAT_UNKNOWN } else { DXGI_FORMAT_R32G32B32A32_FLOAT },
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: if buffer { D3D12_TEXTURE_LAYOUT_ROW_MAJOR } else { D3D12_TEXTURE_LAYOUT_UNKNOWN },
                Flags: if buffer { D3D12_RESOURCE_FLAG_NONE } else { D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET },
                ..Default::default()
            };
            let state = if buffer { D3D12_RESOURCE_STATE_COPY_DEST } else { D3D12_RESOURCE_STATE_RENDER_TARGET };
            // SAFETY: a plain creation with live descriptions and a valid out pointer.
            unsafe {
                device
                    .CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() }, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made)
                    .unwrap();
            }
            made.unwrap()
        };
        let (target, back) = (make(D3D12_HEAP_TYPE_DEFAULT, false), make(D3D12_HEAP_TYPE_READBACK, true));
        // SAFETY: every object is alive until the queue has finished, which is waited for, and
        // the mapped range holds the four floats the copy wrote.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
            let memory: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &memory, &pso).unwrap();
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() })
                .unwrap();
            let view = heap.GetCPUDescriptorHandleForHeapStart();
            device.CreateRenderTargetView(&target, None, view);
            list.SetGraphicsRootSignature(&root);
            list.OMSetRenderTargets(1, Some(&view), false, None);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: 1.0, Height: 1.0, MaxDepth: 1.0, ..Default::default() }]);
            list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: 1, bottom: 1 }]);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.DrawInstanced(3, 1, 0, 0);
            let transition = D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::transmute_copy(&target),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET,
                StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
            };
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: std::mem::ManuallyDrop::new(transition) },
                ..Default::default()
            }]);
            let from = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::transmute_copy(&target), ..Default::default() };
            let mut to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&back),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                ..Default::default()
            };
            to.Anonymous.PlacedFootprint.Footprint = D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32G32B32A32_FLOAT, Width: 1, Height: 1, Depth: 1, RowPitch: 256 };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.Signal(&fence, 1).unwrap();
            // (with no event it returns once the value is reached)
            fence.SetEventOnCompletion(1, Default::default()).unwrap();
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            at.cast::<[f32; 4]>().read_unaligned()
        }
    }

    fn named(shader: &HostShader, tag: FourCC) -> Vec<(String, u32, Option<u32>)> {
        let container = Container::parse(&shader.dxil).unwrap();
        signature(container.part(tag).unwrap().data).unwrap().into_iter().map(|e| (e.name.to_string(), e.index, e.row)).collect()
    }

    /// The first stage loses what the pixel program does not read, and nothing else: system
    /// values stay, and what is read keeps its name, its index and its row.
    #[test]
    fn a_vertex_program_writes_what_the_pixel_program_reads() {
        let written = [element("SV_Position", 0, 3, 0, 15), element("TEXCOORD", 0, 0, 1, 15), element("TEXCOORD", 1, 0, 2, 15), element("COLOR", 0, 0, 3, 15)];
        // The pixel program names TEXCOORD1 and does not read it; it reads part of COLOR0.
        let read = [element("SV_Position", 0, 3, 0, 0), element("TEXCOORD", 0, 0, 1, 3), element("TEXCOORD", 1, 0, 2, 0), element("COLOR", 0, 0, 3, 8)];
        let _one = crate::emit::host::GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (vs, ps) = (program(false, &written, None), program(true, &read, None));
        let reads = PixelReads::of(Some(&ps)).unwrap();
        assert!(reads.spares(&vs).unwrap() && reads.spares(&ps).unwrap());
        let (linked_vs, linked_ps) = (program(false, &written, Some(&reads)), program(true, &read, Some(&reads)));
        let kept = [("SV_Position".to_owned(), 0, Some(0)), ("TEXCOORD".into(), 0, Some(1)), ("COLOR".into(), 0, Some(3))];
        assert_eq!(named(&linked_vs, FourCC::OSG1), kept);
        assert_eq!(named(&linked_ps, FourCC::ISG1), kept);
        assert!(!reads.spares(&linked_vs).unwrap() && !reads.spares(&linked_ps).unwrap());
        // The same set again: the pixel program linked reads what it read.
        assert_eq!(PixelReads::of(Some(&linked_ps)).unwrap().key(), reads.key());
        // Without a pixel program only the position is left; another set has another key.
        let none = PixelReads::of(None).unwrap();
        assert_ne!(none.key(), reads.key());
        assert_eq!(named(&program(false, &written, Some(&none)), FourCC::OSG1), kept[..1]);
        assert!(PixelReads::of(Some(&vs)).is_err());
        if let Ok(mut v) = crate::emit::validator::Validator::load(crate::emit::validator::Validator::default_path().as_deref()) {
            for shader in [&vs, &ps, &linked_vs, &linked_ps] {
                v.validate(&mut shader.dxil.clone()).unwrap();
            }
        }
        // The pairs draw the same: what the pixel program reads of each attribute.
        let want = [number(&written[1], 0), number(&written[1], 1), 0.0, number(&written[3], 3)];
        let hosts = hosts();
        assert!(!hosts.is_empty(), "no SM 6.6 device");
        for (host, warp) in hosts {
            let [whole, linked] = [(&vs, &ps), (&linked_vs, &linked_ps)].map(|(vs, ps)| drawn(&host, vs, ps));
            assert_eq!((whole, linked), (want, want), "WARP: {warp}");
        }
        let bytes = linked_vs.dxil.clone();
        assert_eq!(same_bindings(linked_vs, &vs).unwrap(), bytes);
        let mut other = program(false, &written, Some(&reads));
        other.root_cbvs.push(1);
        assert!(same_bindings(other, &vs).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::super::{bitcode::Attr, shader::Shader};

    #[test]
    fn pixel_reads_are_remapped_not_discarded() {
        let mut shader = Shader::new(true);
        let id = shader.m.i32(2);
        let row = shader.m.i32(0);
        let column = shader.m.i8(0);
        for (operation, opcode) in [("loadInput.f32", 4), ("attributeAtVertex.f32", 137)] {
            shader.op(
                shader.entry,
                operation,
                Attr::ReadNone,
                shader.t.f32,
                opcode,
                &[id, row, column, row],
            );
        }
        assert!(!shader.m.prune_signature(&[true, true, false], true));
        assert!(shader.m.prune_signature(&[true, false, true], true));
        for operation in ["dx.op.loadInput.f32", "dx.op.attributeAtVertex.f32"] {
            let args = shader.m.call_args(operation).next().unwrap();
            assert_eq!(shader.m.int_value(args[1]), Some(1));
        }
    }
}
