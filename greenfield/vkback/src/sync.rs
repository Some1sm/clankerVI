//! Precise sync: epochs between barrier points, the barriers between them, and the command
//! buffers that carry an epoch's prologue (descriptor copies and ExecuteIndirect argument clamps).
//! Moved out of lib.rs (rule 4) with the clamp prologue of direct mode.

use crate::{fx::FxMap, VulkanBackend, STAGE_SIZE};
use ash::vk;
use frame::d3d::{BarrierGroup, GroupBarrier, ResBarrier};

/// Whether barrier destination stages/accesses are narrowed from D3D12 barriers (`VKB_NARROW_DST=1`
/// opt-in; defaults to `false` -> `ALL_COMMANDS` dst while still narrowing `src` to dirty writer
/// buckets and eliding zero-write barriers, because narrowed `dst` breaks GTA 6 HDR auto-exposure on RADV).
pub(crate) fn narrow_dst_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VKB_NARROW_DST").is_some_and(|v| v == "1"))
}

#[inline]
pub(crate) fn fallback_dst() -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
    (
        vk::PipelineStageFlags2::ALL_COMMANDS,
        vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE | vk::AccessFlags2::INDIRECT_COMMAND_READ,
    )
}

#[inline]
fn access_covers(have: vk::AccessFlags2, need: vk::AccessFlags2) -> bool {
    use vk::AccessFlags2 as A;
    if have.contains(need) {
        return true;
    }
    const ALL_READS: u64 = A::INDIRECT_COMMAND_READ.as_raw()
        | A::INDEX_READ.as_raw()
        | A::VERTEX_ATTRIBUTE_READ.as_raw()
        | A::UNIFORM_READ.as_raw()
        | A::SHADER_READ.as_raw()
        | A::COLOR_ATTACHMENT_READ.as_raw()
        | A::DEPTH_STENCIL_ATTACHMENT_READ.as_raw()
        | A::TRANSFER_READ.as_raw()
        | A::HOST_READ.as_raw()
        | A::MEMORY_READ.as_raw();
    const ALL_WRITES: u64 = A::SHADER_WRITE.as_raw()
        | A::COLOR_ATTACHMENT_WRITE.as_raw()
        | A::DEPTH_STENCIL_ATTACHMENT_WRITE.as_raw()
        | A::TRANSFER_WRITE.as_raw()
        | A::HOST_WRITE.as_raw()
        | A::MEMORY_WRITE.as_raw();
    let mut rem = need.as_raw() & !have.as_raw();
    if have.contains(A::MEMORY_READ) {
        rem &= !ALL_READS;
    }
    if have.contains(A::MEMORY_WRITE) {
        rem &= !ALL_WRITES;
    }
    rem == 0
}

#[inline]
fn stage_covers(have: vk::PipelineStageFlags2, need: vk::PipelineStageFlags2) -> bool {
    use vk::PipelineStageFlags2 as S;
    if have.contains(S::ALL_COMMANDS) || have.contains(need) {
        return true;
    }
    const GRAPHICS_STAGES: u64 = S::DRAW_INDIRECT.as_raw()
        | S::INDEX_INPUT.as_raw()
        | S::VERTEX_INPUT.as_raw()
        | S::VERTEX_ATTRIBUTE_INPUT.as_raw()
        | S::VERTEX_SHADER.as_raw()
        | S::TESSELLATION_CONTROL_SHADER.as_raw()
        | S::TESSELLATION_EVALUATION_SHADER.as_raw()
        | S::GEOMETRY_SHADER.as_raw()
        | S::TASK_SHADER_EXT.as_raw()
        | S::MESH_SHADER_EXT.as_raw()
        | S::FRAGMENT_SHADER.as_raw()
        | S::EARLY_FRAGMENT_TESTS.as_raw()
        | S::LATE_FRAGMENT_TESTS.as_raw()
        | S::COLOR_ATTACHMENT_OUTPUT.as_raw()
        | S::ALL_GRAPHICS.as_raw();
    const TRANSFER_STAGES: u64 = S::COPY.as_raw()
        | S::RESOLVE.as_raw()
        | S::BLIT.as_raw()
        | S::CLEAR.as_raw()
        | S::ALL_TRANSFER.as_raw();
    let mut rem = need.as_raw() & !have.as_raw();
    if have.contains(S::ALL_GRAPHICS) {
        rem &= !GRAPHICS_STAGES;
    }
    if have.contains(S::ALL_TRANSFER) {
        rem &= !TRANSFER_STAGES;
    }
    rem == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriterBucket {
    Compute = 0,
    GraphicsShader = 1,
    ColorAtt = 2,
    DepthAtt = 3,
    Transfer = 4,
}

impl WriterBucket {
    #[inline]
    pub(crate) const fn src(self) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
        use vk::AccessFlags2 as A;
        use vk::PipelineStageFlags2 as S;
        match self {
            Self::Compute => (S::COMPUTE_SHADER, A::SHADER_WRITE),
            Self::GraphicsShader => (S::ALL_GRAPHICS, A::SHADER_WRITE),
            Self::ColorAtt => (S::COLOR_ATTACHMENT_OUTPUT, A::COLOR_ATTACHMENT_WRITE),
            Self::DepthAtt => (
                S::from_raw(S::EARLY_FRAGMENT_TESTS.as_raw() | S::LATE_FRAGMENT_TESTS.as_raw()),
                A::DEPTH_STENCIL_ATTACHMENT_WRITE,
            ),
            Self::Transfer => (S::ALL_TRANSFER, A::TRANSFER_WRITE),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SyncedScope {
    entries: [(vk::PipelineStageFlags2, vk::AccessFlags2); 8],
    len: usize,
}

impl SyncedScope {
    #[inline]
    fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    fn covers(&self, dst_s: vk::PipelineStageFlags2, dst_a: vk::AccessFlags2) -> bool {
        let covered = self.entries[..self.len]
            .iter()
            .filter(|(_, a)| access_covers(*a, dst_a))
            .fold(vk::PipelineStageFlags2::NONE, |acc, (s, _)| acc | *s);
        !covered.is_empty() && stage_covers(covered, dst_s)
    }

    #[inline]
    fn record(&mut self, dst_s: vk::PipelineStageFlags2, dst_a: vk::AccessFlags2) {
        if dst_s.is_empty() {
            return;
        }
        for (s, a) in &mut self.entries[..self.len] {
            if *a == dst_a {
                *s |= dst_s;
                return;
            }
        }
        if self.len < self.entries.len() {
            self.entries[self.len] = (dst_s, dst_a);
            self.len += 1;
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BucketState {
    pending_writes: bool,
    global_dirty: bool,
    synced: SyncedScope,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ResDirty {
    pub(crate) src_stage: vk::PipelineStageFlags2,
    pub(crate) src_access: vk::AccessFlags2,
    synced: SyncedScope,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BarrierDemand {
    pub(crate) dst_stage: vk::PipelineStageFlags2,
    pub(crate) dst_access: vk::AccessFlags2,
    pub(crate) global: bool,
    pub(crate) resources: Vec<u64>,
}

const DIRTY_RES_CAP: usize = 1024;
const ALL_BUCKETS: [WriterBucket; 5] = [
    WriterBucket::Compute,
    WriterBucket::GraphicsShader,
    WriterBucket::ColorAtt,
    WriterBucket::DepthAtt,
    WriterBucket::Transfer,
];

/// Tracks per-writer-bucket and per-resource dirty state across narrowed consumer barriers
/// so synchronizing one consumer stage (e.g. COMPUTE -> COMPUTE) never drops pending writes
/// for another consumer stage (e.g. COMPUTE -> FRAGMENT).
#[derive(Clone, Debug, Default)]
pub(crate) struct BarrierTracker {
    buckets: [BucketState; 5],
    pub(crate) dirty_res: FxMap<u64, ResDirty>,
    pub(crate) global_shader_dirty: bool,
    pending_dst: (vk::PipelineStageFlags2, vk::AccessFlags2),
    pub(crate) pending_resources: Option<Vec<u64>>,
    pending_global: bool,
}

impl BarrierTracker {
    #[inline]
    pub(crate) fn has_pending_work(&self) -> bool {
        self.buckets.iter().any(|b| b.pending_writes)
    }

    pub(crate) fn record_write(&mut self, bucket: WriterBucket, res: Option<u64>, global: bool) {
        let b = &mut self.buckets[bucket as usize];
        b.pending_writes = true;
        b.global_dirty |= global;
        b.synced.clear();
        if matches!(bucket, WriterBucket::Compute | WriterBucket::GraphicsShader)
            || (bucket == WriterBucket::Transfer && global)
        {
            self.global_shader_dirty = true;
        }
        if let Some(id) = res.filter(|&id| id != 0) {
            if self.dirty_res.len() >= DIRTY_RES_CAP && !self.dirty_res.contains_key(&id) {
                self.promote_overflow();
            }
            let (ss, sa) = bucket.src();
            let entry = self.dirty_res.entry(id).or_default();
            entry.src_stage |= ss;
            entry.src_access |= sa;
            entry.synced.clear();
        }
    }

    fn promote_overflow(&mut self) {
        for b in &mut self.buckets {
            if b.pending_writes {
                b.global_dirty = true;
            }
        }
        self.global_shader_dirty = true;
        self.dirty_res.clear();
    }

    pub(crate) fn mark_all_commands_dirty(&mut self) {
        for b in ALL_BUCKETS {
            self.record_write(b, None, true);
        }
    }

    pub(crate) fn add_demand(&mut self, d: &BarrierDemand) {
        self.pending_dst.0 |= d.dst_stage;
        self.pending_dst.1 |= d.dst_access;
        if d.global {
            self.pending_global = true;
            self.pending_resources = None;
        } else if !self.pending_global {
            let list = self.pending_resources.get_or_insert_with(Vec::new);
            list.extend_from_slice(&d.resources);
        }
    }

    pub(crate) fn add_global_fallback(&mut self) {
        let (ds, da) = fallback_dst();
        self.pending_dst.0 |= ds;
        self.pending_dst.1 |= da;
        self.pending_global = true;
        self.pending_resources = None;
    }

    pub(crate) fn clear_pending(&mut self) {
        self.pending_dst = (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
        self.pending_global = false;
        self.pending_resources = None;
    }

    /// Resolves the next barrier `(src_stage, src_access, dst_stage, dst_access)` or returns `None`
    /// when every referenced resource / dirty bucket is already synchronized for `dst`.
    pub(crate) fn resolve_barrier(
        &mut self,
        narrow: bool,
    ) -> Option<(vk::PipelineStageFlags2, vk::AccessFlags2, vk::PipelineStageFlags2, vk::AccessFlags2)> {
        let pending_dst = std::mem::take(&mut self.pending_dst);
        let pending_global = std::mem::take(&mut self.pending_global);
        let pending_res = self.pending_resources.take();
        if !self.has_pending_work() {
            return None;
        }
        let (dst_s, dst_a) = if narrow && !pending_dst.0.is_empty() {
            pending_dst
        } else {
            fallback_dst()
        };
        let full_flush = stage_covers(dst_s, vk::PipelineStageFlags2::ALL_COMMANDS)
            && access_covers(dst_a, vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE);
        if !narrow || full_flush {
            let mut src_s = vk::PipelineStageFlags2::NONE;
            let mut src_a = vk::AccessFlags2::NONE;
            for kind in ALL_BUCKETS {
                let b = &mut self.buckets[kind as usize];
                if b.pending_writes {
                    let (bs, ba) = kind.src();
                    src_s |= bs;
                    src_a |= ba;
                    b.pending_writes = false;
                    b.global_dirty = false;
                    b.synced.clear();
                }
            }
            self.dirty_res.clear();
            self.global_shader_dirty = false;
            return (!src_s.is_empty()).then_some((src_s, src_a, dst_s, dst_a));
        }

        let mut emit_s = vk::PipelineStageFlags2::NONE;
        let mut emit_a = vk::AccessFlags2::NONE;
        if pending_global || pending_res.as_ref().is_none_or(Vec::is_empty) {
            for kind in ALL_BUCKETS {
                let b = &mut self.buckets[kind as usize];
                if b.pending_writes && !b.synced.covers(dst_s, dst_a) {
                    let (bs, ba) = kind.src();
                    emit_s |= bs;
                    emit_a |= ba;
                    b.synced.record(dst_s, dst_a);
                }
            }
            if !emit_s.is_empty() {
                for r in self.dirty_res.values_mut() {
                    if stage_covers(emit_s, r.src_stage) && access_covers(emit_a, r.src_access) {
                        r.synced.record(dst_s, dst_a);
                    }
                }
            }
        } else if let Some(res_ids) = pending_res {
            for id in res_ids {
                if let Some(r) = self.dirty_res.get_mut(&id)
                    && !r.synced.covers(dst_s, dst_a)
                {
                    emit_s |= r.src_stage;
                    emit_a |= r.src_access;
                    r.synced.record(dst_s, dst_a);
                }
            }
            for kind in ALL_BUCKETS {
                let b = &mut self.buckets[kind as usize];
                if b.pending_writes && b.global_dirty && !b.synced.covers(dst_s, dst_a) {
                    let (bs, ba) = kind.src();
                    emit_s |= bs;
                    emit_a |= ba;
                    b.synced.record(dst_s, dst_a);
                }
            }
        }
        (!emit_s.is_empty()).then_some((emit_s, emit_a, dst_s, dst_a))
    }
}

fn map_d3d_sync(sync: u32) -> vk::PipelineStageFlags2 {
    use vk::PipelineStageFlags2 as S;
    const ALL: u32 = 0x1;
    const DRAW: u32 = 0x2;
    const INDEX_INPUT: u32 = 0x4;
    const VERTEX_SHADING: u32 = 0x8;
    const PIXEL_SHADING: u32 = 0x10;
    const DEPTH_STENCIL: u32 = 0x20;
    const RENDER_TARGET: u32 = 0x40;
    const COMPUTE_SHADING: u32 = 0x80;
    const RAYTRACING: u32 = 0x100;
    const COPY: u32 = 0x200;
    const RESOLVE: u32 = 0x400;
    const EXECUTE_INDIRECT: u32 = 0x800;
    const ALL_SHADING: u32 = 0x1000;
    const NON_PIXEL_SHADING: u32 = 0x2000;
    const CLEAR_UAV: u32 = 0x8000;
    const AS: u32 = 0x800000 | 0x1000000;
    let known = ALL
        | DRAW
        | INDEX_INPUT
        | VERTEX_SHADING
        | PIXEL_SHADING
        | DEPTH_STENCIL
        | RENDER_TARGET
        | COMPUTE_SHADING
        | RAYTRACING
        | COPY
        | RESOLVE
        | EXECUTE_INDIRECT
        | ALL_SHADING
        | NON_PIXEL_SHADING
        | CLEAR_UAV
        | AS;
    if sync & ALL != 0 || (sync & !known) != 0 {
        return S::ALL_COMMANDS;
    }
    let mut out = S::NONE;
    if sync & DRAW != 0 {
        out |= S::ALL_GRAPHICS;
    }
    if sync & INDEX_INPUT != 0 {
        out |= S::VERTEX_INPUT;
    }
    if sync & VERTEX_SHADING != 0 {
        out |= S::VERTEX_SHADER
            | S::TESSELLATION_CONTROL_SHADER
            | S::TESSELLATION_EVALUATION_SHADER
            | S::GEOMETRY_SHADER
            | S::TASK_SHADER_EXT
            | S::MESH_SHADER_EXT;
    }
    if sync & PIXEL_SHADING != 0 {
        out |= S::FRAGMENT_SHADER;
    }
    if sync & DEPTH_STENCIL != 0 {
        out |= S::EARLY_FRAGMENT_TESTS | S::LATE_FRAGMENT_TESTS;
    }
    if sync & RENDER_TARGET != 0 {
        out |= S::COLOR_ATTACHMENT_OUTPUT;
    }
    if sync & (COMPUTE_SHADING | RAYTRACING) != 0 {
        out |= S::COMPUTE_SHADER;
    }
    if sync & (COPY | RESOLVE) != 0 {
        out |= S::ALL_TRANSFER;
    }
    if sync & EXECUTE_INDIRECT != 0 {
        out |= S::DRAW_INDIRECT | S::COMPUTE_SHADER;
    }
    if sync & ALL_SHADING != 0 {
        out |= S::ALL_GRAPHICS | S::COMPUTE_SHADER;
    }
    if sync & NON_PIXEL_SHADING != 0 {
        out |= S::VERTEX_SHADER
            | S::TESSELLATION_CONTROL_SHADER
            | S::TESSELLATION_EVALUATION_SHADER
            | S::GEOMETRY_SHADER
            | S::TASK_SHADER_EXT
            | S::MESH_SHADER_EXT
            | S::COMPUTE_SHADER;
    }
    if sync & (CLEAR_UAV | AS) != 0 {
        out |= S::COMPUTE_SHADER | S::ALL_TRANSFER;
    }
    out
}

fn map_d3d_access(access: u32) -> vk::AccessFlags2 {
    use vk::AccessFlags2 as A;
    if access == 0 {
        return A::MEMORY_READ | A::MEMORY_WRITE;
    }
    if access == 0x8000_0000 {
        return A::NONE;
    }
    const KNOWN: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x400000 | 0x800000;
    if (access & !KNOWN) != 0 {
        return A::MEMORY_READ | A::MEMORY_WRITE;
    }
    let mut out = A::NONE;
    if access & 0x1 != 0 {
        out |= A::VERTEX_ATTRIBUTE_READ | A::SHADER_READ;
    }
    if access & 0x2 != 0 {
        out |= A::UNIFORM_READ | A::SHADER_READ;
    }
    if access & 0x4 != 0 {
        out |= A::INDEX_READ | A::SHADER_READ;
    }
    if access & 0x8 != 0 {
        out |= A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE;
    }
    if access & 0x10 != 0 {
        out |= A::SHADER_READ | A::SHADER_WRITE;
    }
    if access & 0x20 != 0 {
        out |= A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE;
    }
    if access & 0x40 != 0 {
        out |= A::DEPTH_STENCIL_ATTACHMENT_READ;
    }
    if access & 0x80 != 0 {
        out |= A::SHADER_READ;
    }
    if access & 0x200 != 0 {
        out |= A::INDIRECT_COMMAND_READ | A::SHADER_READ;
    }
    if access & (0x400 | 0x1000) != 0 {
        out |= A::TRANSFER_WRITE;
    }
    if access & (0x800 | 0x2000) != 0 {
        out |= A::TRANSFER_READ;
    }
    if access & (0x400000 | 0x800000) != 0 {
        out |= A::SHADER_READ | A::SHADER_WRITE;
    }
    out
}

fn map_res_state_dst(state: u32) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
    use vk::AccessFlags2 as A;
    use vk::PipelineStageFlags2 as S;
    if state == 0 {
        return fallback_dst();
    }
    const KNOWN: u32 =
        0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x400000;
    if (state & !KNOWN) != 0 {
        return fallback_dst();
    }
    let mut s = S::NONE;
    let mut a = A::NONE;
    if state & 0x1 != 0 {
        s |= S::ALL_GRAPHICS | S::COMPUTE_SHADER;
        a |= A::VERTEX_ATTRIBUTE_READ | A::UNIFORM_READ | A::SHADER_READ;
    }
    if state & 0x2 != 0 {
        s |= S::INDEX_INPUT | S::ALL_GRAPHICS;
        a |= A::INDEX_READ | A::SHADER_READ;
    }
    if state & 0x4 != 0 {
        s |= S::COLOR_ATTACHMENT_OUTPUT;
        a |= A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE;
    }
    if state & 0x8 != 0 {
        s |= S::ALL_GRAPHICS | S::COMPUTE_SHADER;
        a |= A::SHADER_READ | A::SHADER_WRITE;
    }
    if state & 0x10 != 0 {
        s |= S::EARLY_FRAGMENT_TESTS | S::LATE_FRAGMENT_TESTS;
        a |= A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE;
    }
    if state & 0x20 != 0 {
        s |= S::EARLY_FRAGMENT_TESTS | S::LATE_FRAGMENT_TESTS;
        a |= A::DEPTH_STENCIL_ATTACHMENT_READ;
    }
    if state & 0x40 != 0 {
        s |= S::VERTEX_SHADER
            | S::TESSELLATION_CONTROL_SHADER
            | S::TESSELLATION_EVALUATION_SHADER
            | S::GEOMETRY_SHADER
            | S::TASK_SHADER_EXT
            | S::MESH_SHADER_EXT
            | S::COMPUTE_SHADER;
        a |= A::SHADER_READ;
    }
    if state & 0x80 != 0 {
        s |= S::FRAGMENT_SHADER;
        a |= A::SHADER_READ;
    }
    if state & 0x100 != 0 {
        s |= S::ALL_GRAPHICS;
        a |= A::MEMORY_WRITE;
    }
    if state & 0x200 != 0 {
        s |= S::DRAW_INDIRECT | S::COMPUTE_SHADER;
        a |= A::INDIRECT_COMMAND_READ | A::SHADER_READ;
    }
    if state & (0x400 | 0x1000) != 0 {
        s |= S::ALL_TRANSFER;
        a |= A::TRANSFER_WRITE;
    }
    if state & (0x800 | 0x2000) != 0 {
        s |= S::ALL_TRANSFER;
        a |= A::TRANSFER_READ;
    }
    if state & 0x400000 != 0 {
        s |= S::COMPUTE_SHADER | S::ALL_TRANSFER;
        a |= A::SHADER_READ | A::SHADER_WRITE;
    }
    (s, a)
}

/// Computes destination scope and resource filter from legacy D3D12 `ResourceBarrier` list.
/// Returns `None` if every barrier is a `BEGIN_ONLY` split half or read-only state transition.
pub(crate) fn res_barrier_scope(b: &[ResBarrier]) -> Option<BarrierDemand> {
    const WRITES: u32 = 0x4 | 0x8 | 0x10 | 0x100 | 0x400 | 0x1000;
    let read_only = |s: u32| s != 0 && s & WRITES == 0;
    let mut dst_stage = vk::PipelineStageFlags2::NONE;
    let mut dst_access = vk::AccessFlags2::NONE;
    let mut global = false;
    let mut resources = Vec::new();
    let mut needed = false;
    for x in b {
        match *x {
            ResBarrier::Transition { flags, .. } if flags & 1 != 0 => {}
            ResBarrier::Transition { before, after, .. } if read_only(before) && read_only(after) => {}
            ResBarrier::Transition { resource, after, .. } => {
                needed = true;
                let (s, a) = map_res_state_dst(after);
                dst_stage |= s;
                dst_access |= a;
                if resource == 0 {
                    global = true;
                } else if !global {
                    resources.push(resource);
                }
            }
            ResBarrier::Uav { resource } => {
                needed = true;
                dst_stage |= vk::PipelineStageFlags2::ALL_GRAPHICS | vk::PipelineStageFlags2::COMPUTE_SHADER;
                dst_access |= vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE;
                if resource == 0 {
                    global = true;
                } else if !global {
                    resources.push(resource);
                }
            }
            ResBarrier::Aliasing { .. } | ResBarrier::Other(_) => {
                needed = true;
                let (s, a) = fallback_dst();
                dst_stage |= s;
                dst_access |= a;
                global = true;
            }
        }
    }
    needed.then_some(BarrierDemand { dst_stage, dst_access, global, resources })
}

/// Computes the union destination stage, access scope, and optional resource filter required by
/// a D3D12 `BarrierGroups` call. Returns `None` if every entry only transitions between read states
/// or has `SyncBefore`/`SyncAfter == NONE` or `AccessBefore == NO_ACCESS`.
pub(crate) fn d3d_barrier_group_scope(g: &[BarrierGroup]) -> Option<BarrierDemand> {
    const WRITE_ACCESS: u32 = 0x8 | 0x10 | 0x20 | 0x100 | 0x400 | 0x1000 | 0x800000;
    let mut dst_stage = vk::PipelineStageFlags2::NONE;
    let mut dst_access = vk::AccessFlags2::NONE;
    let mut global = false;
    let mut resources = Vec::new();
    let mut needed = false;
    for group in g {
        for b in &group.barriers {
            let (sync, access, res) = match *b {
                GroupBarrier::Global { sync, access } => (sync, access, None),
                GroupBarrier::Texture { resource, sync, access, .. }
                | GroupBarrier::Buffer { resource, sync, access, .. } => (sync, access, Some(resource)),
            };
            if sync[0] == 0 || sync[1] == 0 {
                continue;
            }
            if access[0] == 0x8000_0000 {
                continue;
            }
            if access[0] != 0 && (access[0] & WRITE_ACCESS) == 0 {
                continue;
            }
            needed = true;
            dst_stage |= map_d3d_sync(sync[1]);
            dst_access |= if access[1] == 0x8000_0000 {
                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
            } else {
                map_d3d_access(access[1])
            };
            match res {
                Some(id) if id != 0 && !global => resources.push(id),
                _ => global = true,
            }
        }
    }
    needed.then_some(BarrierDemand { dst_stage, dst_access, global, resources })
}

/// Destination stage/access helper kept for unit tests and callers needing only stage/access.
#[cfg(test)]
pub(crate) fn d3d_barrier_group_dst(g: &[BarrierGroup]) -> Option<(vk::PipelineStageFlags2, vk::AccessFlags2)> {
    d3d_barrier_group_scope(g).map(|d| (d.dst_stage, d.dst_access))
}

impl VulkanBackend {
    /// A barrier from everything recorded since the last one to the pending destination scope.
    pub(crate) fn barrier_since(&mut self, cb: vk::CommandBuffer) {
        let Some((src, acc, dst_s, dst_a)) = self.barrier_tracker.resolve_barrier(narrow_dst_on()) else {
            self.sync_stats.elided_barriers += 1;
            return;
        };
        if !src.intersects(vk::PipelineStageFlags2::ALL_COMMANDS)
            || !dst_s.intersects(vk::PipelineStageFlags2::ALL_COMMANDS)
        {
            self.sync_stats.narrow_barriers += 1;
        }
        let b = [vk::MemoryBarrier2::default()
            .src_stage_mask(src)
            .src_access_mask(acc)
            .dst_stage_mask(dst_s)
            .dst_access_mask(dst_a)];
        unsafe { self.vk.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&b)) };
        self.sync_stats.barriers += 1;
    }

    /// Records the write buckets and known target resources touched by an op of `class` after
    /// its pre-op barriers have been flushed.
    fn record_op_writes(&mut self, class: &str, clear_res: Option<u64>) {
        match class {
            "op: dispatch" => {
                if self.clamp_pro.is_some() {
                    self.wrote_after_pro = true;
                }
                self.barrier_tracker.record_write(WriterBucket::Compute, None, true);
            }
            "op: draw" => {
                if self.clamp_pro.is_some() {
                    self.wrote_after_pro = true;
                }
                self.barrier_tracker.record_write(WriterBucket::GraphicsShader, None, true);
                for r in &self.rec.targets {
                    self.barrier_tracker.record_write(WriterBucket::ColorAtt, Some(r.resource), true);
                }
                if let Some(d) = &self.rec.depth_target
                    && (!self.rec.list_state.dsv_read_only.0 || !self.rec.list_state.dsv_read_only.1)
                {
                    self.barrier_tracker.record_write(WriterBucket::DepthAtt, Some(d.resource), true);
                }
            }
            "op: clear" => {
                if let Some(r) = clear_res.filter(|&id| id != 0) {
                    self.barrier_tracker.record_write(WriterBucket::Transfer, Some(r), true);
                    self.barrier_tracker.record_write(WriterBucket::ColorAtt, Some(r), true);
                    self.barrier_tracker.record_write(WriterBucket::DepthAtt, Some(r), true);
                } else {
                    self.barrier_tracker.record_write(WriterBucket::Transfer, None, true);
                }
            }
            "op: copy" => {
                let copy_res = self.copy_dst.take();
                self.barrier_tracker.record_write(WriterBucket::Transfer, copy_res, true);
            }
            _ => {}
        }
    }

    /// Precise sync. Descriptor writes are hoisted to the start of the current epoch (one copy batch,
    /// executed before the epoch's first op) unless an op of the epoch already read the slot: then a new
    /// epoch starts. Between ops, a global barrier only where the title put one (D3D12 barriers are
    /// required for UAV and state hazards), around copies, after internal writes, and between two
    /// draws/clears on the same image (which D3D12 orders by itself).
    pub(crate) fn pre_op_precise(&mut self, cb: vk::CommandBuffer, class: &'static str) -> vk::CommandBuffer {
        // VKB_TLCAP (tlcap.rs): the op's slot reads and target-less draws, while a mark records.
        self.tlcap_op(cb, class);
        self.sync_stats.ops += 1;
        let mut cb = cb;
        let is_copy = class == "op: copy";
        if is_copy && !self.need_barrier && !self.after_barrier {
            self.sync_stats.copy_barriers += 1;
        }
        if is_copy || std::mem::take(&mut self.after_barrier) {
            self.need_barrier = true;
            self.barrier_tracker.add_global_fallback();
        }
        // A barrier point (or a descriptor conflict) starts a new epoch; its prologue holds the barrier,
        // the epoch's descriptor copies and its indirect-argument clamps.
        if self.conflict || self.need_barrier {
            if self.conflict && !self.need_barrier {
                self.sync_stats.conflict_epochs += 1;
            }
            self.conflict = false;
            self.end_pass(cb);
            if self.direct && self.pending.is_empty() {
                // Nothing to hoist: the barrier goes in line, in the same command buffer.
                self.inline_epoch(cb);
            } else {
                cb = self.flush_epoch(cb);
            }
        }
        if !self.pending.is_empty() {
            let total: u64 = self.pending.iter().map(|w| u64::from(w.len)).sum();
            if self.stage_head + total > STAGE_SIZE {
                self.note("descriptor staging ring overflow (writes dropped)", || format!("{total} bytes"));
                self.pending.clear();
            }
            for w in std::mem::take(&mut self.pending) {
                let at = self.stage_head;
                unsafe { std::ptr::copy_nonoverlapping(w.data.as_ptr(), self.stage.ptr.add(at as usize), w.len as usize) };
                self.stage_head += u64::from(w.len);
                match self.epoch_copies.last_mut() {
                    Some((b, l)) if *b == w.buf && l.src_offset + l.size == at && l.dst_offset + l.size == w.off => l.size += u64::from(w.len),
                    _ => self.epoch_copies.push((w.buf, vk::BufferCopy { src_offset: at, dst_offset: w.off, size: u64::from(w.len) })),
                }
            }
        }
        let mut atts = [0u64; 9];
        let mut n_atts = 0usize;
        let mut clear_res = None;
        match class {
            "op: draw" => {
                for r in self.rec.targets.iter().chain(self.rec.depth_target.iter()).map(|t| t.resource) {
                    if n_atts < atts.len() {
                        atts[n_atts] = r;
                        n_atts += 1;
                    }
                }
            }
            "op: clear" => {
                clear_res = self.clear_att.take();
                if let Some(r) = clear_res {
                    atts[0] = r;
                    n_atts = 1;
                }
            }
            _ => {}
        }
        let atts = &atts[..n_atts];
        let continuing = class == "op: draw" && self.same_pass();
        if continuing {
            // Same pass: Vulkan keeps primitive order for attachment writes, as D3D12 does.
            self.sync_stats.merged_draws += 1;
        } else if atts.iter().any(|a| self.att_written.contains(a)) {
            self.sync_stats.attachment_barriers += 1;
            self.att_written.clear();
            self.end_pass(cb);
            // Attachment to attachment (draws, clears): only the graphics/transfer stages.
            let st = vk::PipelineStageFlags2::ALL_GRAPHICS | vk::PipelineStageFlags2::ALL_TRANSFER;
            let b = [vk::MemoryBarrier2::default()
                .src_stage_mask(st)
                .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE | vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::SHADER_WRITE)
                .dst_stage_mask(st)
                .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)];
            unsafe { self.vk.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&b)) };
            self.sync_stats.barriers += 1;
        }
        self.att_written.extend(atts.iter().copied());
        self.record_op_writes(class, clear_res);
        self.body_ops += 1;
        if is_copy {
            self.after_barrier = true;
        }
        // Drained, not taken: both sets keep their capacity from op to op.
        if !self.cur_reads.is_empty() {
            self.epoch_reads.extend(self.cur_reads.drain());
        }
        cb
    }

    /// Precise with direct descriptors: a new epoch without a new command buffer (the barrier
    /// against everything recorded since the last one, in line).
    pub(crate) fn inline_epoch(&mut self, cb: vk::CommandBuffer) {
        self.close_clamps();
        self.sync_stats.epochs += 1;
        if self.barrier_tracker.has_pending_work() {
            self.barrier_since(cb);
        } else {
            self.barrier_tracker.clear_pending();
        }
        self.epoch_reads.clear();
        self.att_written.clear();
        self.need_barrier = false;
        self.body_ops = 0;
    }

    /// Precise: closes the epoch of `body` (its prologue: barrier, descriptor copies, barrier; then
    /// the body) and opens a new one.
    pub(crate) fn flush_epoch(&mut self, body: vk::CommandBuffer) -> vk::CommandBuffer {
        self.close_epoch(body);
        let cb = self.vk.new_cb();
        self.bound.0 = vk::CommandBuffer::null();
        self.cb = Some(cb);
        self.ts(cb);
        self.cb_gen += 1;
        self.mark(cb, "other (list start, non-op commands)");
        cb
    }

    pub(crate) fn close_epoch(&mut self, body: vk::CommandBuffer) {
        self.close_clamps();
        self.sync_stats.epochs += 1;
        self.end_pass(body);
        let copies = std::mem::take(&mut self.epoch_copies);
        let clamps = std::mem::take(&mut self.epoch_clamps);
        let body_ops = std::mem::take(&mut self.body_ops);
        unsafe {
            self.mark(body, "end");
            self.ts(body);
            self.vk.end(body);
            // An empty epoch with nothing to copy or clamp needs no prologue: the next one's barrier
            // covers everything recorded since the last barrier (`since`).
            if body_ops == 0 && copies.is_empty() && clamps.is_empty() {
                self.sync_stats.skipped_prologues += 1;
                self.ended.push(body);
            } else {
                let pro = self.vk.new_cb();
                self.ts(pro);
                self.cb_gen += 1;
                self.mark(pro, "sync: epoch prologue (barriers, descriptor copies, clamps)");
                // Prologue k runs after body k-1: order it (and earlier unsynchronised work) first.
                let ran = self.barrier_tracker.has_pending_work();
                if ran {
                    self.barrier_since(pro);
                } else {
                    self.barrier_tracker.clear_pending();
                }
                if !copies.is_empty() || !clamps.is_empty() {
                    let mut by_buf: Vec<(vk::Buffer, Vec<vk::BufferCopy>)> = vec![];
                    for (b, c) in copies {
                        match by_buf.iter_mut().find(|x| x.0 == b) {
                            Some(x) => x.1.push(c),
                            None => by_buf.push((b, vec![c])),
                        }
                    }
                    for (buf, regions) in by_buf {
                        self.vk.cmd_copy_buffer(pro, self.stage.buf, buf, &regions);
                        self.barrier_tracker.record_write(WriterBucket::Transfer, None, true);
                    }
                    if !clamps.is_empty() {
                        self.vk.cmd_bind_pipeline(pro, vk::PipelineBindPoint::COMPUTE, self.clamp.0);
                        for pc in &clamps {
                            self.vk.cmd_push_constants(pro, self.clamp.1, vk::ShaderStageFlags::COMPUTE, 0, pc);
                            self.vk.cmd_dispatch(pro, 1, 1, 1);
                        }
                        self.barrier_tracker.record_write(WriterBucket::Compute, None, true);
                    }
                    self.barrier_tracker.add_global_fallback();
                    self.barrier_since(pro);
                }
                self.mark(pro, "end");
                self.ts(pro);
                self.vk.end(pro);
                self.ended.push(pro);
                self.ended.push(body);
            }
        }
        self.epoch_reads.clear();
        self.att_written.clear();
        self.need_barrier = false;
    }

    /// Direct mode: the command buffer that holds this epoch's ExecuteIndirect argument clamps, the
    /// clamp pipeline bound. The first clamp of an epoch ends the current command buffer there and
    /// puts the prologue between it and a new one for the rest of the epoch; later clamps of the epoch
    /// go into the same prologue, and `close_clamps` ends it at the next barrier point with one
    /// compute-to-indirect barrier. As the staged mode's epoch prologue (`close_epoch`), and as D3D12
    /// requires: the arguments are final at the epoch's barrier (an earlier writer needs a transition
    /// to INDIRECT_ARGUMENT), so every clamp of the epoch may run right after it. An inline clamp
    /// instead cost every indirect op a compute dispatch, a CS-to-indirect drain, the end of its
    /// render pass and an attachment barrier for the next draw (learnings perf-spikes.md, hand-off 6).
    /// Returns the buffer to record the clamp dispatch into (not `self.cb`) and whether it is `cb`
    /// itself (the in-line fallback: the caller then orders the clamp before the op with a barrier).
    pub(crate) fn clamp_prologue(&mut self, cb: vk::CommandBuffer) -> (vk::CommandBuffer, bool) {
        if let Some(p) = self.clamp_pro {
            return (p, false);
        }
        unsafe {
            if !self.epoch_copies.is_empty() {
                // Deliberate fallback: this epoch's descriptor copies go before `cb` (close_epoch),
                // so a prologue after part of it would split the epoch from its copies. Direct mode
                // stages copies only for buffers without a CPU mapping (`queue_write`); counted.
                self.note("ExecuteIndirect clamp in line (the epoch has staged descriptor copies)", String::new);
                self.end_pass(cb);
                self.vk.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, self.clamp.0);
                self.bound.0 = vk::CommandBuffer::null();
                return (cb, true);
            }
            self.end_pass(cb);
            self.mark(cb, "end");
            self.ts(cb);
            self.vk.end(cb);
            self.ended.push(cb);
            let pro = self.vk.new_cb();
            self.vk.cmd_bind_pipeline(pro, vk::PipelineBindPoint::COMPUTE, self.clamp.0);
            // Its place in submission order is taken now; it is ended before the list is.
            self.ended.push(pro);
            let body = self.vk.new_cb();
            self.bound.0 = vk::CommandBuffer::null();
            self.cb = Some(body);
            self.ts(body);
            self.cb_gen += 1;
            self.mark(body, "other (list start, non-op commands)");
            self.clamp_pro = Some(pro);
            self.wrote_after_pro = false;
            self.sync_stats.clamp_prologues += 1;
            (pro, false)
        }
    }

    /// `VKB_CLAMP_VERIFY=1` (gpu-hints #5): an indirect dispatch whose arguments a draw or dispatch
    /// of its epoch may have written after the epoch's clamp prologue read them gets a check right
    /// before it, in a command buffer of its own (as `clamp_prologue`, so the body's bindings and push
    /// constants stay untouched): clamp.comp in verify mode compares the record as it is now with the
    /// prologue's copy and reports a difference (clampreport.rs, why 64). Writes nothing the op reads.
    /// Owner up-ports-2; removal: once the count is answered (kept as a debug switch while the
    /// clamp's placement is open).
    pub(crate) fn verify_clamp(&mut self, cb: vk::CommandBuffer, pc: &[u8; 32]) {
        let mut v = *pc;
        let kind = u32::from_le_bytes(v[16..20].try_into().unwrap()) | 16;
        v[16..20].copy_from_slice(&kind.to_le_bytes());
        unsafe {
            self.end_pass(cb);
            self.mark(cb, "end");
            self.ts(cb);
            self.vk.end(cb);
            self.ended.push(cb);
            let check = self.vk.new_cb();
            // Everything before it (the epoch's writes) done and visible to its reads.
            self.barrier_all(check);
            self.vk.cmd_bind_pipeline(check, vk::PipelineBindPoint::COMPUTE, self.clamp.0);
            self.vk.cmd_push_constants(check, self.clamp.1, vk::ShaderStageFlags::COMPUTE, 0, &v);
            self.vk.cmd_dispatch(check, 1, 1, 1);
            self.vk.end(check);
            self.ended.push(check);
            let body = self.vk.new_cb();
            self.bound.0 = vk::CommandBuffer::null();
            self.cb = Some(body);
            self.ts(body);
            self.cb_gen += 1;
            self.mark(body, "other (list start, non-op commands)");
        }
        self.sync_stats.clamp_verifies += 1;
    }

    /// Ends the open clamp prologue (at a barrier point or the list's end): one barrier makes its
    /// clamps' writes visible to the indirect reads of the epoch's ops.
    pub(crate) fn close_clamps(&mut self) {
        let Some(pro) = self.clamp_pro.take() else { return };
        self.clamp_barrier(pro);
        self.vk.end(pro);
    }

    /// Clamp writes (compute) before indirect argument reads.
    pub(crate) fn clamp_barrier(&mut self, cb: vk::CommandBuffer) {
        let b = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::DRAW_INDIRECT)
            .dst_access_mask(vk::AccessFlags2::INDIRECT_COMMAND_READ)];
        unsafe { self.vk.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&b)) };
        self.sync_stats.barriers += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_compute_and_rt_barriers_without_all_commands() {
        let g = [BarrierGroup {
            kind: 2,
            barriers: vec![GroupBarrier::Buffer {
                resource: 1,
                sync: [0x80, 0x80],   // COMPUTE_SHADING -> COMPUTE_SHADING
                access: [0x10, 0x80], // UNORDERED_ACCESS -> SHADER_RESOURCE
                offset: 0,
                size: u64::MAX,
            }],
        }];
        let (s, a) = d3d_barrier_group_dst(&g).unwrap();
        assert_eq!(s, vk::PipelineStageFlags2::COMPUTE_SHADER);
        assert_eq!(a, vk::AccessFlags2::SHADER_READ);
    }

    #[test]
    fn skips_read_only_and_sync_after_none() {
        let g = [BarrierGroup {
            kind: 1,
            barriers: vec![
                GroupBarrier::Texture {
                    resource: 1,
                    sync: [0x10, 0x80],
                    access: [0x80, 0x80], // SHADER_RESOURCE -> SHADER_RESOURCE (read-only)
                    layout: [0, 0],
                    subresources: [0; 6],
                },
                GroupBarrier::Buffer {
                    resource: 2,
                    sync: [0x80, 0], // SyncAfter == NONE
                    access: [0x10, 0],
                    offset: 0,
                    size: 64,
                },
                GroupBarrier::Buffer {
                    resource: 3,
                    sync: [0x80, 0x80],
                    access: [0x8000_0000, 0x10], // AccessBefore == NO_ACCESS
                    offset: 0,
                    size: 64,
                },
            ],
        }];
        assert_eq!(d3d_barrier_group_dst(&g), None);
    }

    #[test]
    fn common_access_falls_back_to_memory_read_write() {
        let g = [BarrierGroup {
            kind: 0,
            barriers: vec![GroupBarrier::Global {
                sync: [0x40, 0x2], // RENDER_TARGET -> DRAW
                access: [0, 0],    // COMMON -> COMMON
            }],
        }];
        let (s, a) = d3d_barrier_group_dst(&g).unwrap();
        assert_eq!(s, vk::PipelineStageFlags2::ALL_GRAPHICS);
        assert_eq!(a, vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE);
    }

    #[test]
    fn compute_barrier_preserves_pending_writes_for_fragment_consumer() {
        let mut t = BarrierTracker::default();
        t.record_write(WriterBucket::Compute, None, true);
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::COMPUTE_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: false,
            resources: vec![0x100],
        });
        let b1 = t.resolve_barrier(true).expect("first compute->compute barrier must emit");
        assert_eq!(b1.0, vk::PipelineStageFlags2::COMPUTE_SHADER);
        assert_eq!(b1.1, vk::AccessFlags2::SHADER_WRITE);
        assert_eq!(b1.2, vk::PipelineStageFlags2::COMPUTE_SHADER);
        assert_eq!(b1.3, vk::AccessFlags2::SHADER_READ);

        // No new compute dispatch; a different consumer stage (FRAGMENT_SHADER) must STILL get a barrier!
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::FRAGMENT_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: false,
            resources: vec![0x200],
        });
        let b2 = t.resolve_barrier(true).expect("compute->fragment barrier must NOT be dropped");
        assert_eq!(b2.0, vk::PipelineStageFlags2::COMPUTE_SHADER);
        assert_eq!(b2.1, vk::AccessFlags2::SHADER_WRITE);
        assert_eq!(b2.2, vk::PipelineStageFlags2::FRAGMENT_SHADER);
        assert_eq!(b2.3, vk::AccessFlags2::SHADER_READ);
    }

    #[test]
    fn redundant_same_consumer_barrier_is_elided() {
        let mut t = BarrierTracker::default();
        t.record_write(WriterBucket::Compute, None, true);
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::COMPUTE_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: false,
            resources: vec![0x10],
        });
        assert!(t.resolve_barrier(true).is_some());

        // Same consumer stage+access before any new compute write -> elided.
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::COMPUTE_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: false,
            resources: vec![0x20],
        });
        assert_eq!(t.resolve_barrier(true), None);

        // After a new compute write, synced scopes clear so the barrier fires again.
        t.record_write(WriterBucket::Compute, None, true);
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::COMPUTE_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: false,
            resources: vec![0x20],
        });
        assert!(t.resolve_barrier(true).is_some());
    }

    #[test]
    fn all_commands_flush_clears_buckets_and_dirty_res() {
        let mut t = BarrierTracker::default();
        t.record_write(WriterBucket::Compute, None, true);
        t.record_write(WriterBucket::ColorAtt, Some(0xabc), false);
        assert!(t.global_shader_dirty);
        assert!(t.dirty_res.contains_key(&0xabc));

        t.add_global_fallback();
        let b = t.resolve_barrier(true).expect("all-commands flush must emit");
        assert_eq!(b.2, vk::PipelineStageFlags2::ALL_COMMANDS);
        assert!(!t.has_pending_work());
        assert!(!t.global_shader_dirty);
        assert!(t.dirty_res.is_empty());

        // Subsequent barrier with no writes is elided.
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::FRAGMENT_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: true,
            resources: vec![],
        });
        assert_eq!(t.resolve_barrier(true), None);
    }

    #[test]
    fn skips_clean_resource_when_global_shader_dirty_is_false() {
        let mut t = BarrierTracker::default();
        // Color target 0x1111 was cleared/rendered; no global shader writes ran.
        t.record_write(WriterBucket::ColorAtt, Some(0x1111), false);
        t.record_write(WriterBucket::Transfer, Some(0x2222), false);
        assert!(!t.global_shader_dirty);

        // Barrier only naming an untouched resource 0x9999 -> completely elided!
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::FRAGMENT_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: false,
            resources: vec![0x9999],
        });
        assert_eq!(t.resolve_barrier(true), None);

        // Barrier naming dirty resource 0x1111 -> emits ONLY ColorAtt source stage.
        t.add_demand(&BarrierDemand {
            dst_stage: vk::PipelineStageFlags2::FRAGMENT_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ,
            global: false,
            resources: vec![0x1111],
        });
        let b = t.resolve_barrier(true).expect("dirty resource must emit barrier");
        assert_eq!(b.0, vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT);
        assert_eq!(b.1, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE);
        assert_eq!(b.2, vk::PipelineStageFlags2::FRAGMENT_SHADER);
        assert_eq!(b.3, vk::AccessFlags2::SHADER_READ);
    }

    #[test]
    fn indirect_and_constant_buffer_barriers_include_bda_shader_read() {
        let g = [BarrierGroup {
            kind: 2,
            barriers: vec![
                GroupBarrier::Buffer {
                    resource: 1,
                    sync: [0x80, 0x800], // COMPUTE_SHADING -> EXECUTE_INDIRECT
                    access: [0x10, 0x200], // UNORDERED_ACCESS -> INDIRECT_ARGUMENT
                    offset: 0,
                    size: u64::MAX,
                },
                GroupBarrier::Buffer {
                    resource: 2,
                    sync: [0x80, 0x10], // COMPUTE_SHADING -> PIXEL_SHADING
                    access: [0x10, 0x2], // UNORDERED_ACCESS -> CONSTANT_BUFFER
                    offset: 0,
                    size: u64::MAX,
                },
            ],
        }];
        let (s, a) = d3d_barrier_group_dst(&g).unwrap();
        assert!(s.contains(vk::PipelineStageFlags2::DRAW_INDIRECT));
        assert!(s.contains(vk::PipelineStageFlags2::COMPUTE_SHADER));
        assert!(s.contains(vk::PipelineStageFlags2::FRAGMENT_SHADER));
        assert!(a.contains(vk::AccessFlags2::INDIRECT_COMMAND_READ));
        assert!(a.contains(vk::AccessFlags2::UNIFORM_READ));
        assert!(a.contains(vk::AccessFlags2::SHADER_READ));
    }

    #[test]
    fn d3d12_barrier_sync_constants_and_no_access_dst_map_accurately() {
        let g = [BarrierGroup {
            kind: 2,
            barriers: vec![
                GroupBarrier::Buffer {
                    resource: 1,
                    sync: [0x80, 0x1000], // COMPUTE_SHADING -> ALL_SHADING (0x1000)
                    access: [0x10, 0x80], // UNORDERED_ACCESS -> SHADER_RESOURCE
                    offset: 0,
                    size: u64::MAX,
                },
                GroupBarrier::Buffer {
                    resource: 2,
                    sync: [0x80, 0x2000], // COMPUTE_SHADING -> NON_PIXEL_SHADING (0x2000)
                    access: [0x10, 0x80],
                    offset: 0,
                    size: u64::MAX,
                },
                GroupBarrier::Buffer {
                    resource: 3,
                    sync: [0x80, 0x8000], // COMPUTE_SHADING -> CLEAR_UAV (0x8000)
                    access: [0x10, 0x8000_0000], // -> NO_ACCESS (must keep MEMORY_READ|WRITE)
                    offset: 0,
                    size: u64::MAX,
                },
                GroupBarrier::Buffer {
                    resource: 4,
                    sync: [0x200, 0x4], // COPY -> INDEX_INPUT / INPUT_ASSEMBLER (0x4)
                    access: [0x400, 0x1], // COPY_DEST -> VERTEX_BUFFER
                    offset: 0,
                    size: u64::MAX,
                },
            ],
        }];
        let (s, a) = d3d_barrier_group_dst(&g).unwrap();
        assert!(!s.contains(vk::PipelineStageFlags2::ALL_COMMANDS));
        assert!(s.contains(vk::PipelineStageFlags2::ALL_GRAPHICS));
        assert!(s.contains(vk::PipelineStageFlags2::COMPUTE_SHADER));
        assert!(s.contains(vk::PipelineStageFlags2::VERTEX_INPUT));
        assert!(s.contains(vk::PipelineStageFlags2::ALL_TRANSFER));
        assert!(a.contains(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE));
    }
}
