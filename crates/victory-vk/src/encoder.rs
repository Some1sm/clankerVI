//! Phase 4 Milestone 4: Lock-free direct Vulkan 1.4 command encoder and pipeline cache.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::VkError;
use crate::compute::{ComputePipeline, ComputePushConstants};
use crate::descriptors::BindlessHeap;
use crate::device::{BdaBuffer, VkDeviceContext};
use crate::ffi::{
    VK_ACCESS_2_INDIRECT_COMMAND_READ_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
    VK_ACCESS_2_SHADER_WRITE_BIT, VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
    VK_PIPELINE_STAGE_2_DRAW_INDIRECT_BIT, VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
    VK_STRUCTURE_TYPE_MEMORY_BARRIER_2, VkBufferCopy, VkCommandBuffer, VkDependencyInfo,
    VkMemoryBarrier2,
};
use crate::pool::ThreadCommandPool;
use crate::render::{
    DepthTarget, GraphicsPipeline, GraphicsPipelineDesc, RenderTarget, SampledTexture,
    cmd_begin_rendering_mrt, cmd_end_rendering_any,
};

/// Thread-safe pipeline cache keyed by 64-bit SPIR-V/program hash.
pub struct VkPipelineCache {
    ctx: Arc<VkDeviceContext>,
    compute: RwLock<HashMap<u64, Arc<ComputePipeline>>>,
    graphics: RwLock<HashMap<u64, Arc<GraphicsPipeline>>>,
}

impl VkPipelineCache {
    pub fn new(ctx: Arc<VkDeviceContext>) -> Self {
        Self {
            ctx,
            compute: RwLock::new(HashMap::new()),
            graphics: RwLock::new(HashMap::new()),
        }
    }

    pub fn get_or_create_compute(
        &self,
        key: u64,
        spirv_words: &[u32],
        push_constant_size: u32,
    ) -> Result<Arc<ComputePipeline>, VkError> {
        if let Some(p) = self.compute.read().unwrap().get(&key) {
            return Ok(Arc::clone(p));
        }
        let created = Arc::new(ComputePipeline::from_spirv(
            Arc::clone(&self.ctx),
            spirv_words,
            push_constant_size,
        )?);
        let mut w = self.compute.write().unwrap();
        Ok(Arc::clone(w.entry(key).or_insert(created)))
    }

    pub fn get_or_create_graphics(
        &self,
        key: u64,
        vs_words: &[u32],
        fs_words: &[u32],
        color_format: u32,
        push_constant_size: u32,
    ) -> Result<Arc<GraphicsPipeline>, VkError> {
        if let Some(p) = self.graphics.read().unwrap().get(&key) {
            return Ok(Arc::clone(p));
        }
        let created = Arc::new(GraphicsPipeline::from_spirv_dynamic(
            Arc::clone(&self.ctx),
            vs_words,
            fs_words,
            color_format,
            push_constant_size,
        )?);
        let mut w = self.graphics.write().unwrap();
        Ok(Arc::clone(w.entry(key).or_insert(created)))
    }

    pub fn get_or_create_graphics_desc(
        &self,
        key: u64,
        vs_words: &[u32],
        fs_words: &[u32],
        desc: &GraphicsPipelineDesc<'_>,
    ) -> Result<Arc<GraphicsPipeline>, VkError> {
        if let Some(p) = self.graphics.read().unwrap().get(&key) {
            return Ok(Arc::clone(p));
        }
        let created = Arc::new(GraphicsPipeline::from_desc(
            Arc::clone(&self.ctx),
            vs_words,
            fs_words,
            desc,
        )?);
        let mut w = self.graphics.write().unwrap();
        Ok(Arc::clone(w.entry(key).or_insert(created)))
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.compute.read().unwrap().len(),
            self.graphics.read().unwrap().len(),
        )
    }
}

/// Per-thread lock-free direct Vulkan 1.4 command encoder for parallel recording.
pub struct VkCommandEncoder {
    ctx: Arc<VkDeviceContext>,
    pool: ThreadCommandPool,
    active: Option<VkCommandBuffer>,
    pub draw_calls: u64,
    pub dispatches: u64,
}

// SAFETY: A VkCommandEncoder wraps a single-owner ThreadCommandPool and can be moved between threads cleanly.
unsafe impl Send for VkCommandEncoder {}

impl VkCommandEncoder {
    pub fn new(ctx: Arc<VkDeviceContext>) -> Result<Self, VkError> {
        let pool = ThreadCommandPool::new(Arc::clone(&ctx))?;
        Ok(Self {
            ctx,
            pool,
            active: None,
            draw_calls: 0,
            dispatches: 0,
        })
    }

    pub fn reset_pool(&mut self) -> Result<(), VkError> {
        self.active = None;
        self.draw_calls = 0;
        self.dispatches = 0;
        self.pool.reset()
    }

    pub fn begin(&mut self) -> Result<VkCommandBuffer, VkError> {
        let cmd = self.pool.begin_primary()?;
        self.active = Some(cmd);
        Ok(cmd)
    }

    pub fn begin_rendering(&mut self, target: &RenderTarget, clear_rgba: [f32; 4]) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        target.cmd_begin_rendering(cmd, clear_rgba);
        Ok(())
    }

    pub fn begin_rendering_mrt(
        &mut self,
        width: u32,
        height: u32,
        color_attachments: &[(&RenderTarget, [f32; 4])],
        depth: Option<(&DepthTarget, f32)>,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        cmd_begin_rendering_mrt(&self.ctx, cmd, width, height, color_attachments, depth);
        Ok(())
    }

    pub fn end_rendering_any(&mut self) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        cmd_end_rendering_any(&self.ctx, cmd);
        Ok(())
    }

    pub fn bind_bindless_graphics(
        &mut self,
        pipeline: &GraphicsPipeline,
        heap: &BindlessHeap,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        pipeline.cmd_bind_descriptor_set(cmd, heap.set);
        Ok(())
    }

    pub fn upload_texture(
        &mut self,
        texture: &SampledTexture,
        staging: &BdaBuffer,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        texture.cmd_upload_from_buffer(cmd, staging);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn transition_render_target(
        &mut self,
        target: &RenderTarget,
        old_layout: u32,
        new_layout: u32,
        src_stage: u64,
        src_access: u64,
        dst_stage: u64,
        dst_access: u64,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        target.cmd_transition(
            cmd, old_layout, new_layout, src_stage, src_access, dst_stage, dst_access,
        );
        Ok(())
    }

    pub fn draw_bda(
        &mut self,
        pipeline: &GraphicsPipeline,
        pc: &ComputePushConstants,
        vertex_count: u32,
        width: u32,
        height: u32,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        pipeline.cmd_bind_and_draw(cmd, pc, vertex_count, width, height);
        self.draw_calls += 1;
        Ok(())
    }

    pub fn end_rendering(&mut self, target: &RenderTarget) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        target.cmd_end_rendering(cmd);
        Ok(())
    }

    pub fn dispatch_bda(
        &mut self,
        pipeline: &ComputePipeline,
        pc: &ComputePushConstants,
        groups: [u32; 3],
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        pipeline.cmd_bind_and_dispatch(cmd, pc, groups);
        self.dispatches += 1;
        Ok(())
    }

    pub fn compute_barrier(&mut self, pipeline: &ComputePipeline) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        pipeline.cmd_compute_barrier(cmd);
        Ok(())
    }

    /// Inserts a `COMPUTE_SHADER -> DRAW_INDIRECT` barrier so clamped indirect arguments
    /// written by compute shaders are visible to subsequent indirect draws and dispatches.
    pub fn compute_to_indirect_barrier(&mut self) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        let barrier = VkMemoryBarrier2 {
            sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER_2,
            pNext: std::ptr::null(),
            srcStageMask: VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
            srcAccessMask: VK_ACCESS_2_SHADER_WRITE_BIT | VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
            dstStageMask: VK_PIPELINE_STAGE_2_DRAW_INDIRECT_BIT,
            dstAccessMask: VK_ACCESS_2_INDIRECT_COMMAND_READ_BIT,
        };
        let dep = VkDependencyInfo {
            sType: VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
            pNext: std::ptr::null(),
            dependencyFlags: 0,
            memoryBarrierCount: 1,
            pMemoryBarriers: &barrier,
            bufferMemoryBarrierCount: 0,
            pBufferMemoryBarriers: std::ptr::null(),
            imageMemoryBarrierCount: 0,
            pImageMemoryBarriers: std::ptr::null(),
        };
        unsafe { (self.ctx.fns.cmd_pipeline_barrier2)(cmd, &dep) };
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_indirect(
        &mut self,
        pipeline: &GraphicsPipeline,
        pc: &ComputePushConstants,
        indirect_buf: &BdaBuffer,
        offset: u64,
        draw_count: u32,
        stride: u32,
        width: u32,
        height: u32,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        pipeline.cmd_bind_and_draw_indirect(
            cmd,
            pc,
            indirect_buf,
            offset,
            draw_count,
            stride,
            width,
            height,
        );
        self.draw_calls += u64::from(draw_count);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_indexed_indirect(
        &mut self,
        pipeline: &GraphicsPipeline,
        pc: &ComputePushConstants,
        indirect_buf: &BdaBuffer,
        offset: u64,
        draw_count: u32,
        stride: u32,
        width: u32,
        height: u32,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        pipeline.cmd_bind_and_draw_indexed_indirect(
            cmd,
            pc,
            indirect_buf,
            offset,
            draw_count,
            stride,
            width,
            height,
        );
        self.draw_calls += u64::from(draw_count);
        Ok(())
    }

    pub fn dispatch_indirect(
        &mut self,
        pipeline: &ComputePipeline,
        pc: &ComputePushConstants,
        indirect_buf: &BdaBuffer,
        offset: u64,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        pipeline.cmd_bind_and_dispatch_indirect(cmd, pc, indirect_buf, offset);
        self.dispatches += 1;
        Ok(())
    }

    pub fn bind_index_buffer(
        &mut self,
        buf: &BdaBuffer,
        offset: u64,
        index_type: u32,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        unsafe { (self.ctx.fns.cmd_bind_index_buffer)(cmd, buf.buffer, offset, index_type) };
        Ok(())
    }

    pub fn copy_buffer(
        &mut self,
        src: &BdaBuffer,
        dst: &BdaBuffer,
        src_off: u64,
        dst_off: u64,
        size: u64,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        let region = VkBufferCopy {
            srcOffset: src_off,
            dstOffset: dst_off,
            size,
        };
        unsafe { (self.ctx.fns.cmd_copy_buffer)(cmd, src.buffer, dst.buffer, 1, &region) };
        Ok(())
    }

    pub fn copy_render_target_to_buffer(
        &mut self,
        target: &RenderTarget,
        dst: &BdaBuffer,
    ) -> Result<(), VkError> {
        let cmd = self
            .active
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        target.cmd_copy_to_buffer(cmd, dst);
        Ok(())
    }

    pub fn finish(&mut self) -> Result<VkCommandBuffer, VkError> {
        let cmd = self
            .active
            .take()
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        self.pool.end(cmd)?;
        Ok(cmd)
    }
}
