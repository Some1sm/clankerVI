//! Compute pipelines and push-constant dispatch using BDA pointers.

use std::ffi::c_void;
use std::ptr::null;
use std::sync::Arc;

use crate::VkError;
use crate::device::{VkDeviceContext, vk_check};
use crate::ffi::{
    VK_ACCESS_2_SHADER_READ_BIT, VK_ACCESS_2_SHADER_STORAGE_READ_BIT,
    VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT, VK_ACCESS_2_SHADER_WRITE_BIT,
    VK_PIPELINE_BIND_POINT_COMPUTE, VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
    VK_SHADER_STAGE_COMPUTE_BIT, VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
    VK_STRUCTURE_TYPE_DEPENDENCY_INFO, VK_STRUCTURE_TYPE_MEMORY_BARRIER_2,
    VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, VkCommandBuffer, VkComputePipelineCreateInfo,
    VkDependencyInfo, VkMemoryBarrier2, VkPipeline, VkPipelineLayout, VkPipelineLayoutCreateInfo,
    VkPipelineShaderStageCreateInfo, VkPushConstantRange, VkShaderModule,
    VkShaderModuleCreateInfo,
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ComputePushConstants {
    pub arg0: u64,
    pub arg1: u64,
    pub arg2: u64,
    pub arg3: u64,
    pub count: u32,
    pub _pad: u32,
}

pub struct ComputePipeline {
    ctx: Arc<VkDeviceContext>,
    shader: VkShaderModule,
    pub layout: VkPipelineLayout,
    pub pipeline: VkPipeline,
    push_size: u32,
}

// SAFETY: Immutable Vulkan pipeline objects can be bound concurrently on multiple command buffers.
unsafe impl Send for ComputePipeline {}
// SAFETY: Concurrent cmdBindPipeline/cmdPushConstants calls do not mutate pipeline state.
unsafe impl Sync for ComputePipeline {}

impl ComputePipeline {
    pub fn from_spirv(
        ctx: Arc<VkDeviceContext>,
        spirv_words: &[u32],
        push_constant_size: u32,
    ) -> Result<Self, VkError> {
        let sm_ci = VkShaderModuleCreateInfo {
            sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            codeSize: std::mem::size_of_val(spirv_words),
            pCode: spirv_words.as_ptr(),
        };
        let mut shader: VkShaderModule = 0;
        vk_check(
            unsafe { (ctx.fns.create_shader_module)(ctx.device, &sm_ci, null(), &mut shader) },
            "vkCreateShaderModule",
        )?;

        let pc_range = VkPushConstantRange {
            stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
            offset: 0,
            size: push_constant_size,
        };
        let pl_ci = VkPipelineLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            pNext: null(),
            flags: 0,
            setLayoutCount: 0,
            pSetLayouts: null(),
            pushConstantRangeCount: u32::from(push_constant_size > 0),
            pPushConstantRanges: if push_constant_size > 0 {
                &pc_range
            } else {
                null()
            },
        };
        let mut layout: VkPipelineLayout = 0;
        if let Err(e) = vk_check(
            unsafe { (ctx.fns.create_pipeline_layout)(ctx.device, &pl_ci, null(), &mut layout) },
            "vkCreatePipelineLayout",
        ) {
            unsafe { (ctx.fns.destroy_shader_module)(ctx.device, shader, null()) };
            return Err(e);
        }

        let cp_ci = VkComputePipelineCreateInfo {
            sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            stage: VkPipelineShaderStageCreateInfo {
                sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                pNext: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_COMPUTE_BIT,
                module: shader,
                pName: c"main".as_ptr(),
                pSpecializationInfo: null(),
            },
            layout,
            basePipelineHandle: 0,
            basePipelineIndex: -1,
        };
        let mut pipeline: VkPipeline = 0;
        if let Err(e) = vk_check(
            unsafe {
                (ctx.fns.create_compute_pipelines)(ctx.device, 0, 1, &cp_ci, null(), &mut pipeline)
            },
            "vkCreateComputePipelines",
        ) {
            unsafe {
                (ctx.fns.destroy_pipeline_layout)(ctx.device, layout, null());
                (ctx.fns.destroy_shader_module)(ctx.device, shader, null());
            }
            return Err(e);
        }

        Ok(Self {
            ctx,
            shader,
            layout,
            pipeline,
            push_size: push_constant_size,
        })
    }

    pub fn cmd_bind_and_dispatch(
        &self,
        cmd: VkCommandBuffer,
        pc: &ComputePushConstants,
        groups: [u32; 3],
    ) {
        self.cmd_bind_state(cmd, pc);
        unsafe {
            (self.ctx.fns.cmd_dispatch)(cmd, groups[0], groups[1], groups[2]);
        }
    }

    pub fn cmd_bind_and_dispatch_indirect(
        &self,
        cmd: VkCommandBuffer,
        pc: &ComputePushConstants,
        indirect_buf: &crate::device::BdaBuffer,
        offset: u64,
    ) {
        self.cmd_bind_state(cmd, pc);
        unsafe {
            (self.ctx.fns.cmd_dispatch_indirect)(cmd, indirect_buf.buffer, offset);
        }
    }

    fn cmd_bind_state(&self, cmd: VkCommandBuffer, pc: &ComputePushConstants) {
        unsafe {
            (self.ctx.fns.cmd_bind_pipeline)(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, self.pipeline);
            if self.push_size > 0 {
                (self.ctx.fns.cmd_push_constants)(
                    cmd,
                    self.layout,
                    VK_SHADER_STAGE_COMPUTE_BIT,
                    0,
                    self.push_size,
                    (pc as *const ComputePushConstants).cast::<c_void>(),
                );
            }
        }
    }

    pub fn cmd_compute_barrier(&self, cmd: VkCommandBuffer) {
        let barrier = VkMemoryBarrier2 {
            sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER_2,
            pNext: null(),
            srcStageMask: VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
            srcAccessMask: VK_ACCESS_2_SHADER_WRITE_BIT | VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
            dstStageMask: VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
            dstAccessMask: VK_ACCESS_2_SHADER_READ_BIT
                | VK_ACCESS_2_SHADER_STORAGE_READ_BIT
                | VK_ACCESS_2_SHADER_WRITE_BIT
                | VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
        };
        let dep = VkDependencyInfo {
            sType: VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
            pNext: null(),
            dependencyFlags: 0,
            memoryBarrierCount: 1,
            pMemoryBarriers: &barrier,
            bufferMemoryBarrierCount: 0,
            pBufferMemoryBarriers: null(),
            imageMemoryBarrierCount: 0,
            pImageMemoryBarriers: null(),
        };
        unsafe { (self.ctx.fns.cmd_pipeline_barrier2)(cmd, &dep) };
    }
}

impl Drop for ComputePipeline {
    fn drop(&mut self) {
        unsafe {
            (self.ctx.fns.destroy_pipeline)(self.ctx.device, self.pipeline, null());
            (self.ctx.fns.destroy_pipeline_layout)(self.ctx.device, self.layout, null());
            (self.ctx.fns.destroy_shader_module)(self.ctx.device, self.shader, null());
        }
    }
}
