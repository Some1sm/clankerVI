//! Owned command-list call representation decoded ahead of time on `vkback-decode`.

use super::Args;
use frame::d3d::*;
use frame::decode::{self, Call, DecodeError};

/// Pre-decoded list call stored inside each [`super::Rec`] so `vkback-live` never
/// re-runs [`decode::decode_call`] during `run_list`, `cut_parts`, `lists_wait`, or `label_writes_of`.
#[derive(Clone, Debug)]
pub(super) enum DecodedCall {
    ListClose,
    ListReset { allocator: u64, pipeline: u64 },
    ListCompanion,
    DispatchX([u32; 4]),
    DispatchXShort(usize),
    Draw { vertex_count: u32, instance_count: u32, start_vertex: u32, start_instance: u32 },
    DrawIndexed { index_count: u32, instance_count: u32, start_index: u32, base_vertex: i32, start_instance: u32 },
    Dispatch { x: u32, y: u32, z: u32 },
    DispatchMesh { x: u32, y: u32, z: u32 },
    DispatchMeshX { groups: u32, a: u64, b: u64, c: u64 },
    CopyBufferRegion { dst: u64, dst_offset: u64, src: u64, src_offset: u64, len: u64 },
    CopyTextureRegion { dst: Option<TexLoc>, x: u32, y: u32, z: u32, src: Option<TexLoc>, src_box: Option<Box3> },
    CopyResource { dst: u64, src: u64 },
    Resolve { dst: u64, dst_sub: u32, src: u64, src_sub: u32, format: u32 },
    Topology(u32),
    Viewports(Vec<Viewport>),
    Scissors(Vec<Rect>),
    BlendFactor(Option<[f32; 4]>),
    StencilRef(u32),
    SetPipeline(u64),
    Barrier(Vec<ResBarrier>),
    BarrierGroupsFull { groups: Vec<BarrierGroup> },
    BarrierGroups { count: u32 },
    Heaps(Vec<u64>),
    ComputeTable { slot: u32, handle: u64 },
    GraphicsTable { slot: u32, handle: u64 },
    ComputeConstant { slot: u32, value: u32, offset: u32 },
    GraphicsConstant { slot: u32, value: u32, offset: u32 },
    ComputeConstants { slot: u32, count: u32, values: Args, offset: u32 },
    GraphicsConstants { slot: u32, count: u32, values: Args, offset: u32 },
    ComputeView { slot: u32, address: u64 },
    GraphicsView { slot: u32, address: u64 },
    IndexBuffer(Option<IndexView>),
    VertexBuffers { start: u32, views: Vec<VertexView> },
    Targets { count: u32, handles: Vec<u64>, single: bool, depth: Option<u64> },
    ClearRtv { handle: u64, color: [f32; 4], rects: Vec<Rect> },
    ClearDsv { handle: u64, flags: u32, depth: f32, stencil: u8, rects: Vec<Rect> },
    ExecuteIndirect { signature: u64, max: u32, args: u64, offset: u64, count: u64, count_offset: u64 },
    CopyMemory { dst: u64, src: u64, len: u64, flags: u32 },
    DepthBounds { min: f32, max: f32 },
    Write32 { address: u64, value: u32 },
    Write64 { address: u64, value: u64, b: u32 },
    WaitValue { address: u64, op: u32, value: u64 },
    WaitValue64 { address: u64, op: u32, value: u64 },
    QueryMark { heap: u64, a: u32, b: u32 },
    ResolveQueries { heap: u64, kind: u32, first: u32, count: u32, buffer: u64, offset: u64 },
    Sync { a: u32, b: u32, c: u64, d: u64 },
    AllocateUpload { size: u64, alignment: u64, address: u64 },
    Other(String),
}

impl DecodedCall {
    pub(super) fn decode(entry: u16, this: u64, args: &[u8]) -> Result<Self, DecodeError> {
        let rec = decode::decode_call(entry, this, args)?;
        Ok(match rec.call {
            Call::ListClose => Self::ListClose,
            Call::ListReset { allocator, pipeline } => Self::ListReset { allocator, pipeline },
            Call::ListResetX(_) | Call::CopyResourceX(_) | Call::CopyTextureRegionX(_) => Self::ListCompanion,
            Call::DispatchX(raw) => {
                if raw.len() >= 16 {
                    let w = |i: usize| u32::from_le_bytes(raw[4 * i..4 * i + 4].try_into().unwrap());
                    Self::DispatchX([w(0), w(1), w(2), w(3)])
                } else {
                    Self::DispatchXShort(raw.len())
                }
            }
            Call::Draw { vertex_count, instance_count, start_vertex, start_instance } => {
                Self::Draw { vertex_count, instance_count, start_vertex, start_instance }
            }
            Call::DrawIndexed { index_count, instance_count, start_index, base_vertex, start_instance } => {
                Self::DrawIndexed { index_count, instance_count, start_index, base_vertex, start_instance }
            }
            Call::Dispatch { x, y, z } => Self::Dispatch { x, y, z },
            Call::DispatchMesh { x, y, z } => Self::DispatchMesh { x, y, z },
            Call::DispatchMeshX { groups, a, b, c } => Self::DispatchMeshX { groups, a, b, c },
            Call::CopyBufferRegion { dst, dst_offset, src, src_offset, len } => {
                Self::CopyBufferRegion { dst, dst_offset, src, src_offset, len }
            }
            Call::CopyTextureRegion { dst, x, y, z, src, src_box } => {
                Self::CopyTextureRegion { dst, x, y, z, src, src_box }
            }
            Call::CopyResource { dst, src } => Self::CopyResource { dst, src },
            Call::Resolve { dst, dst_sub, src, src_sub, format } => {
                Self::Resolve { dst, dst_sub, src, src_sub, format }
            }
            Call::Topology(t) => Self::Topology(t),
            Call::Viewports(v) => Self::Viewports(v),
            Call::Scissors(r) => Self::Scissors(r),
            Call::BlendFactor(f) => Self::BlendFactor(f),
            Call::StencilRef(r) => Self::StencilRef(r),
            Call::SetPipeline(p) => Self::SetPipeline(p),
            Call::Barrier(b) => Self::Barrier(b),
            Call::BarrierGroupsFull { groups } => Self::BarrierGroupsFull { groups },
            Call::BarrierGroups { count } => Self::BarrierGroups { count },
            Call::Heaps(h) => Self::Heaps(h),
            Call::ComputeTable { slot, handle } => Self::ComputeTable { slot, handle },
            Call::GraphicsTable { slot, handle } => Self::GraphicsTable { slot, handle },
            Call::ComputeConstant { slot, value, offset } => Self::ComputeConstant { slot, value, offset },
            Call::GraphicsConstant { slot, value, offset } => Self::GraphicsConstant { slot, value, offset },
            Call::ComputeConstants { slot, count, values, offset } => {
                Self::ComputeConstants { slot, count, values: Args::new(values), offset }
            }
            Call::GraphicsConstants { slot, count, values, offset } => {
                Self::GraphicsConstants { slot, count, values: Args::new(values), offset }
            }
            Call::ComputeView { slot, address } => Self::ComputeView { slot, address },
            Call::GraphicsView { slot, address } => Self::GraphicsView { slot, address },
            Call::IndexBuffer(v) => Self::IndexBuffer(v),
            Call::VertexBuffers { start, views, .. } => Self::VertexBuffers { start, views },
            Call::Targets { count, handles, single, depth } => Self::Targets { count, handles, single, depth },
            Call::ClearRtv { handle, color, rects } => Self::ClearRtv { handle, color, rects },
            Call::ClearDsv { handle, flags, depth, stencil, rects } => {
                Self::ClearDsv { handle, flags, depth, stencil, rects }
            }
            Call::ExecuteIndirect { signature, max, args, offset, count, count_offset } => {
                Self::ExecuteIndirect { signature, max, args, offset, count, count_offset }
            }
            Call::CopyMemory { dst, src, len, flags } => Self::CopyMemory { dst, src, len, flags },
            Call::DepthBounds { min, max } => Self::DepthBounds { min, max },
            Call::Write32 { address, value, .. } => Self::Write32 { address, value },
            Call::Write64 { address, value, b, .. } => Self::Write64 { address, value, b },
            Call::WaitValue { address, op, value } => Self::WaitValue { address, op, value },
            Call::WaitValue64 { address, op, value } => Self::WaitValue64 { address, op, value },
            Call::QueryMark { heap, a, b } => Self::QueryMark { heap, a, b },
            Call::ResolveQueries { heap, kind, first, count, buffer, offset } => {
                Self::ResolveQueries { heap, kind, first, count, buffer, offset }
            }
            Call::Sync { a, b, c, d } => Self::Sync { a, b, c, d },
            Call::AllocateUpload { size, alignment, address } => Self::AllocateUpload { size, alignment, address },
            other => {
                let mut s = format!("{other:?}");
                s.truncate(400);
                Self::Other(s)
            }
        })
    }
}
