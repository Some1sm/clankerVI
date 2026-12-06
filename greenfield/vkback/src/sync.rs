//! Precise sync: epochs between barrier points, the barriers between them, and the command
//! buffers that carry an epoch's prologue (descriptor copies and ExecuteIndirect argument clamps).
//! Moved out of lib.rs (rule 4) with the clamp prologue of direct mode.

use crate::{VulkanBackend, STAGE_SIZE};
use ash::vk;
use frame::d3d::{BarrierGroup, GroupBarrier};

/// Whether D3D12 enhanced barriers narrow `barrier_since`'s destination stage/access masks
/// (`VKB_NARROW_BARRIERS=1` opt-in; defaults to `false` / safe `ALL_COMMANDS` because narrowing
/// causes HDR/reflection synchronization hazards).
pub(crate) fn narrow_barriers_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VKB_NARROW_BARRIERS").is_some_and(|v| v == "1"))
}

#[inline]
pub(crate) fn fallback_dst() -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
    (
        vk::PipelineStageFlags2::ALL_COMMANDS,
        vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE | vk::AccessFlags2::INDIRECT_COMMAND_READ,
    )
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
    const ALL_SHADING: u32 = 0x2000;
    const NON_PIXEL_SHADING: u32 = 0x4000;
    const CLEAR_UAV: u32 = 0x10000;
    const AS: u32 = 0x400000 | 0x800000;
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
        out |= S::INDEX_INPUT;
    }
    if sync & VERTEX_SHADING != 0 {
        out |= S::VERTEX_SHADER | S::TASK_SHADER_EXT | S::MESH_SHADER_EXT;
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
        out |= S::DRAW_INDIRECT;
    }
    if sync & ALL_SHADING != 0 {
        out |= S::ALL_GRAPHICS | S::COMPUTE_SHADER;
    }
    if sync & NON_PIXEL_SHADING != 0 {
        out |= S::VERTEX_SHADER | S::TASK_SHADER_EXT | S::MESH_SHADER_EXT | S::COMPUTE_SHADER;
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
        out |= A::VERTEX_ATTRIBUTE_READ;
    }
    if access & 0x2 != 0 {
        out |= A::UNIFORM_READ;
    }
    if access & 0x4 != 0 {
        out |= A::INDEX_READ;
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
        out |= A::INDIRECT_COMMAND_READ;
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

/// Computes the union destination stage and access scope required by a D3D12 `BarrierGroups` call.
/// Returns `None` if every entry only transitions between read states or has `SyncBefore`/`SyncAfter == NONE`.
pub(crate) fn d3d_barrier_group_dst(g: &[BarrierGroup]) -> Option<(vk::PipelineStageFlags2, vk::AccessFlags2)> {
    const WRITE_ACCESS: u32 = 0x8 | 0x10 | 0x20 | 0x100 | 0x400 | 0x1000 | 0x800000;
    let mut dst_s = vk::PipelineStageFlags2::NONE;
    let mut dst_a = vk::AccessFlags2::NONE;
    let mut needed = false;
    for group in g {
        for b in &group.barriers {
            let (sync, access) = match *b {
                GroupBarrier::Global { sync, access }
                | GroupBarrier::Texture { sync, access, .. }
                | GroupBarrier::Buffer { sync, access, .. } => (sync, access),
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
            dst_s |= map_d3d_sync(sync[1]);
            dst_a |= map_d3d_access(access[1]);
        }
    }
    needed.then_some((dst_s, dst_a))
}

impl VulkanBackend {
    /// Stages and write accesses of an op class (the source scope of a later barrier).
    pub(crate) fn class_scope(class: &str) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
        match class {
            "op: dispatch" => (vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_WRITE),
            "op: draw" => (vk::PipelineStageFlags2::ALL_GRAPHICS, vk::AccessFlags2::SHADER_WRITE | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
            "op: clear" | "op: copy" => (vk::PipelineStageFlags2::ALL_TRANSFER | vk::PipelineStageFlags2::ALL_GRAPHICS, vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
            // indirect: the draw/dispatch it issues registers itself
            _ => (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
        }
    }

    /// A barrier from everything recorded since the last one to the pending destination scope.
    pub(crate) fn barrier_since(&mut self, cb: vk::CommandBuffer) {
        let (src, acc) = self.since;
        let pending = std::mem::take(&mut self.pending_dst);
        let (dst_s, dst_a) = if narrow_barriers_on() && !pending.0.is_empty() {
            pending
        } else {
            fallback_dst()
        };
        if !src.intersects(vk::PipelineStageFlags2::ALL_GRAPHICS | vk::PipelineStageFlags2::ALL_COMMANDS)
            || !dst_s.intersects(vk::PipelineStageFlags2::ALL_GRAPHICS | vk::PipelineStageFlags2::ALL_COMMANDS)
        {
            self.sync_stats.narrow_barriers += 1;
        }
        let b = [vk::MemoryBarrier2::default()
            .src_stage_mask(if src.is_empty() { vk::PipelineStageFlags2::TOP_OF_PIPE } else { src })
            .src_access_mask(acc)
            .dst_stage_mask(dst_s)
            .dst_access_mask(dst_a)];
        unsafe { self.vk.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&b)) };
        self.sync_stats.barriers += 1;
        self.since = (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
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
            let fd = fallback_dst();
            self.pending_dst.0 |= fd.0;
            self.pending_dst.1 |= fd.1;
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
                if let Some(r) = self.clear_att.take() {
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
        let (st, acc) = Self::class_scope(class);
        self.since.0 |= st;
        if self.clamp_pro.is_some() && acc.contains(vk::AccessFlags2::SHADER_WRITE) {
            self.wrote_after_pro = true;
        }
        self.since.1 |= acc;
        self.body_ops += 1;
        if is_copy {
            self.after_barrier = true;
        }
        // Drained, not taken: both sets keep their capacity from op to op.
        self.epoch_reads.extend(self.cur_reads.drain());
        cb
    }

    /// Precise with direct descriptors: a new epoch without a new command buffer (the barrier
    /// against everything recorded since the last one, in line).
    pub(crate) fn inline_epoch(&mut self, cb: vk::CommandBuffer) {
        self.close_clamps();
        self.sync_stats.epochs += 1;
        if !self.since.0.is_empty() {
            self.barrier_since(cb);
        } else {
            self.pending_dst = Default::default();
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
                let ran = !self.since.0.is_empty();
                if ran {
                    self.barrier_since(pro);
                } else {
                    self.pending_dst = Default::default();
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
                        self.since.0 |= vk::PipelineStageFlags2::COPY;
                        self.since.1 |= vk::AccessFlags2::TRANSFER_WRITE;
                    }
                    if !clamps.is_empty() {
                        self.vk.cmd_bind_pipeline(pro, vk::PipelineBindPoint::COMPUTE, self.clamp.0);
                        for pc in &clamps {
                            self.vk.cmd_push_constants(pro, self.clamp.1, vk::ShaderStageFlags::COMPUTE, 0, pc);
                            self.vk.cmd_dispatch(pro, 1, 1, 1);
                        }
                        self.since.0 |= vk::PipelineStageFlags2::COMPUTE_SHADER;
                        self.since.1 |= vk::AccessFlags2::SHADER_WRITE;
                    }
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
}
