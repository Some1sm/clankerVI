//! Gameplay command-stream playback and GPU-VA resource registry for `victory-vk`.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::VkError;
use crate::compute::{ComputePipeline, ComputePushConstants};
use crate::descriptors::BindlessHeap;
use crate::device::{BdaBuffer, VkDeviceContext};
use crate::encoder::VkCommandEncoder;
use crate::ffi::{
    VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_UNDEFINED, VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
};
use crate::render::{DepthTarget, GraphicsPipeline, RenderTarget, SampledTexture};

/// Resource registry keyed by Xbox GPU virtual address (`u64`) for Vulkan 1.4 playback.
#[derive(Default)]
pub struct VkResourceRegistry {
    buffers: RwLock<HashMap<u64, Arc<BdaBuffer>>>,
    textures: RwLock<HashMap<u64, (Arc<SampledTexture>, u32)>>,
    render_targets: RwLock<HashMap<u64, Arc<RenderTarget>>>,
    depth_targets: RwLock<HashMap<u64, Arc<DepthTarget>>>,
}

impl VkResourceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_buffer(&self, gpu_va: u64, buf: Arc<BdaBuffer>) {
        self.buffers.write().unwrap().insert(gpu_va, buf);
    }

    pub fn get_buffer(&self, gpu_va: u64) -> Option<Arc<BdaBuffer>> {
        self.buffers.read().unwrap().get(&gpu_va).cloned()
    }

    pub fn register_texture(&self, gpu_va: u64, tex: Arc<SampledTexture>, bindless_slot: u32) {
        self.textures
            .write()
            .unwrap()
            .insert(gpu_va, (tex, bindless_slot));
    }

    pub fn get_texture(&self, gpu_va: u64) -> Option<(Arc<SampledTexture>, u32)> {
        self.textures.read().unwrap().get(&gpu_va).cloned()
    }

    pub fn register_render_target(&self, gpu_va: u64, rt: Arc<RenderTarget>) {
        self.render_targets.write().unwrap().insert(gpu_va, rt);
    }

    pub fn get_render_target(&self, gpu_va: u64) -> Option<Arc<RenderTarget>> {
        self.render_targets.read().unwrap().get(&gpu_va).cloned()
    }

    pub fn register_depth_target(&self, gpu_va: u64, dt: Arc<DepthTarget>) {
        self.depth_targets.write().unwrap().insert(gpu_va, dt);
    }

    pub fn get_depth_target(&self, gpu_va: u64) -> Option<Arc<DepthTarget>> {
        self.depth_targets.read().unwrap().get(&gpu_va).cloned()
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        (
            self.buffers.read().unwrap().len(),
            self.textures.read().unwrap().len(),
            self.render_targets.read().unwrap().len(),
            self.depth_targets.read().unwrap().len(),
        )
    }
}

/// Recorded Vulkan 1.4 command stream operation for `VICTORY_BACKEND=vulkan` playback.
#[derive(Clone)]
pub enum VkCmd {
    DispatchBda {
        pipeline: Arc<ComputePipeline>,
        pc: ComputePushConstants,
        groups: [u32; 3],
    },
    ClampIndirect {
        clamp_pipeline: Arc<ComputePipeline>,
        args_bda: u64,
        limits_bda: u64,
        job_count: u32,
    },
    ComputeToIndirectBarrier,
    UploadTexture {
        texture: Arc<SampledTexture>,
        staging: Arc<BdaBuffer>,
    },
    BeginRenderingMrt {
        width: u32,
        height: u32,
        color_attachments: Vec<(Arc<RenderTarget>, [f32; 4])>,
        depth: Option<(Arc<DepthTarget>, f32)>,
    },
    BindBindless {
        pipeline: Arc<GraphicsPipeline>,
    },
    DrawBda {
        pipeline: Arc<GraphicsPipeline>,
        pc: ComputePushConstants,
        vertex_count: u32,
        width: u32,
        height: u32,
    },
    DrawIndirect {
        pipeline: Arc<GraphicsPipeline>,
        pc: ComputePushConstants,
        indirect_buf: Arc<BdaBuffer>,
        offset: u64,
        draw_count: u32,
        stride: u32,
        width: u32,
        height: u32,
    },
    DrawIndexedIndirect {
        pipeline: Arc<GraphicsPipeline>,
        pc: ComputePushConstants,
        indirect_buf: Arc<BdaBuffer>,
        offset: u64,
        draw_count: u32,
        stride: u32,
        width: u32,
        height: u32,
    },
    BindIndexBuffer {
        buf: Arc<BdaBuffer>,
        offset: u64,
        index_type: u32,
    },
    CopyBuffer {
        src: Arc<BdaBuffer>,
        dst: Arc<BdaBuffer>,
        src_off: u64,
        dst_off: u64,
        size: u64,
    },
    CopyRenderTargetToBuffer {
        target: Arc<RenderTarget>,
        dst: Arc<BdaBuffer>,
    },
    TransitionRenderTarget {
        target: Arc<RenderTarget>,
        old_layout: u32,
        new_layout: u32,
        src_stage: u64,
        src_access: u64,
        dst_stage: u64,
        dst_access: u64,
    },
    EndRendering,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VkPlaybackStats {
    pub draws: u64,
    pub dispatches: u64,
    pub indirect_clamps: u64,
    pub passes: u64,
    pub timeline_value: u64,
}

/// Executes a slice of `VkCmd` operations onto a single Vulkan 1.4 primary command buffer,
/// waits on the timeline semaphore, and returns execution counters.
pub struct VkCommandPlayer {
    ctx: Arc<VkDeviceContext>,
    heap: Arc<BindlessHeap>,
    encoder: VkCommandEncoder,
}

impl VkCommandPlayer {
    pub fn new(ctx: Arc<VkDeviceContext>, heap: Arc<BindlessHeap>) -> Result<Self, VkError> {
        let encoder = VkCommandEncoder::new(Arc::clone(&ctx))?;
        Ok(Self { ctx, heap, encoder })
    }

    pub fn execute(&mut self, cmds: &[VkCmd]) -> Result<VkPlaybackStats, VkError> {
        self.encoder.reset_pool()?;
        let raw_cmd = self.encoder.begin()?;
        let mut indirect_clamps = 0u64;
        let mut passes = 0u64;

        for item in cmds {
            match item {
                VkCmd::DispatchBda {
                    pipeline,
                    pc,
                    groups,
                } => {
                    self.encoder.dispatch_bda(pipeline, pc, *groups)?;
                }
                VkCmd::ClampIndirect {
                    clamp_pipeline,
                    args_bda,
                    limits_bda,
                    job_count,
                } => {
                    if *job_count > 0 {
                        let pc = ComputePushConstants {
                            arg0: *args_bda,
                            arg1: *limits_bda,
                            count: *job_count,
                            ..Default::default()
                        };
                        self.encoder.dispatch_bda(
                            clamp_pipeline,
                            &pc,
                            [job_count.div_ceil(64), 1, 1],
                        )?;
                        indirect_clamps += 1;
                    }
                }
                VkCmd::ComputeToIndirectBarrier => {
                    self.encoder.compute_to_indirect_barrier()?;
                }
                VkCmd::UploadTexture { texture, staging } => {
                    self.encoder.upload_texture(texture, staging)?;
                }
                VkCmd::BeginRenderingMrt {
                    width,
                    height,
                    color_attachments,
                    depth,
                } => {
                    for (rt, _) in color_attachments {
                        rt.cmd_transition(
                            raw_cmd,
                            VK_IMAGE_LAYOUT_UNDEFINED,
                            VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                            VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
                            0,
                            VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
                            VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
                        );
                    }
                    if let Some((dt, _)) = depth {
                        dt.cmd_transition_to_attachment(raw_cmd);
                    }
                    let color_refs: Vec<(&RenderTarget, [f32; 4])> = color_attachments
                        .iter()
                        .map(|(rt, c)| (rt.as_ref(), *c))
                        .collect();
                    let depth_ref = depth.as_ref().map(|(dt, d)| (dt.as_ref(), *d));
                    self.encoder
                        .begin_rendering_mrt(*width, *height, &color_refs, depth_ref)?;
                    passes += 1;
                }
                VkCmd::BindBindless { pipeline } => {
                    self.encoder.bind_bindless_graphics(pipeline, &self.heap)?;
                }
                VkCmd::DrawBda {
                    pipeline,
                    pc,
                    vertex_count,
                    width,
                    height,
                } => {
                    self.encoder
                        .draw_bda(pipeline, pc, *vertex_count, *width, *height)?;
                }
                VkCmd::DrawIndirect {
                    pipeline,
                    pc,
                    indirect_buf,
                    offset,
                    draw_count,
                    stride,
                    width,
                    height,
                } => {
                    self.encoder.draw_indirect(
                        pipeline,
                        pc,
                        indirect_buf,
                        *offset,
                        *draw_count,
                        *stride,
                        *width,
                        *height,
                    )?;
                }
                VkCmd::DrawIndexedIndirect {
                    pipeline,
                    pc,
                    indirect_buf,
                    offset,
                    draw_count,
                    stride,
                    width,
                    height,
                } => {
                    self.encoder.draw_indexed_indirect(
                        pipeline,
                        pc,
                        indirect_buf,
                        *offset,
                        *draw_count,
                        *stride,
                        *width,
                        *height,
                    )?;
                }
                VkCmd::BindIndexBuffer {
                    buf,
                    offset,
                    index_type,
                } => {
                    self.encoder.bind_index_buffer(buf, *offset, *index_type)?;
                }
                VkCmd::CopyBuffer {
                    src,
                    dst,
                    src_off,
                    dst_off,
                    size,
                } => {
                    self.encoder
                        .copy_buffer(src, dst, *src_off, *dst_off, *size)?;
                }
                VkCmd::CopyRenderTargetToBuffer { target, dst } => {
                    self.encoder.copy_render_target_to_buffer(target, dst)?;
                }
                VkCmd::TransitionRenderTarget {
                    target,
                    old_layout,
                    new_layout,
                    src_stage,
                    src_access,
                    dst_stage,
                    dst_access,
                } => {
                    self.encoder.transition_render_target(
                        target,
                        *old_layout,
                        *new_layout,
                        *src_stage,
                        *src_access,
                        *dst_stage,
                        *dst_access,
                    )?;
                }
                VkCmd::EndRendering => {
                    self.encoder.end_rendering_any()?;
                }
            }
        }

        let cmd = self.encoder.finish()?;
        let timeline_value = self.ctx.submit_one(cmd)?;
        self.ctx.wait_timeline(timeline_value, 5_000_000_000)?;
        Ok(VkPlaybackStats {
            draws: self.encoder.draw_calls,
            dispatches: self.encoder.dispatches,
            indirect_clamps,
            passes,
            timeline_value,
        })
    }
}
