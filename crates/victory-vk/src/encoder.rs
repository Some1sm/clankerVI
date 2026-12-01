//! Phase 4 Milestone 4: Lock-free direct Vulkan 1.4 command encoder and pipeline cache.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::VkError;
use crate::compute::{ComputePipeline, ComputePushConstants};
use crate::device::VkDeviceContext;
use crate::ffi::VkCommandBuffer;
use crate::pool::ThreadCommandPool;
use crate::render::{GraphicsPipeline, RenderTarget};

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

    pub fn counts(&self) -> (usize, usize) {
        (
            self.compute.read().unwrap().len(),
            self.graphics.read().unwrap().len(),
        )
    }
}

/// Per-thread lock-free direct Vulkan 1.4 command encoder for parallel recording.
pub struct VkCommandEncoder {
    pool: ThreadCommandPool,
    active: Option<VkCommandBuffer>,
    pub draw_calls: u64,
    pub dispatches: u64,
}

// SAFETY: A VkCommandEncoder wraps a single-owner ThreadCommandPool and can be moved between threads cleanly.
unsafe impl Send for VkCommandEncoder {}

impl VkCommandEncoder {
    pub fn new(ctx: Arc<VkDeviceContext>) -> Result<Self, VkError> {
        Ok(Self {
            pool: ThreadCommandPool::new(ctx)?,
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

    pub fn finish(&mut self) -> Result<VkCommandBuffer, VkError> {
        let cmd = self
            .active
            .take()
            .ok_or_else(|| VkError::Unsupported("encoder not begun".into()))?;
        self.pool.end(cmd)?;
        Ok(cmd)
    }
}
