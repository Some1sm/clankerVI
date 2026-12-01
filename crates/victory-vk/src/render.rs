//! Vulkan 1.4 `dynamicRendering` targets (zero renderpass/framebuffer objects) & graphics pipelines.

use std::ffi::c_void;
use std::ptr::null;
use std::sync::Arc;

use crate::VkError;
use crate::compute::ComputePushConstants;
use crate::device::{BdaBuffer, VkDeviceContext, vk_check};
use crate::ffi::{
    VK_ATTACHMENT_LOAD_OP_CLEAR, VK_ATTACHMENT_STORE_OP_STORE, VK_COLOR_COMPONENT_RGBA,
    VK_COMPONENT_SWIZZLE_IDENTITY, VK_CULL_MODE_NONE, VK_DYNAMIC_STATE_SCISSOR,
    VK_DYNAMIC_STATE_VIEWPORT, VK_FORMAT_R8G8B8A8_UNORM, VK_FRONT_FACE_COUNTER_CLOCKWISE,
    VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_OPTIMAL,
    VK_IMAGE_TYPE_2D, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, VK_IMAGE_USAGE_SAMPLED_BIT,
    VK_IMAGE_USAGE_TRANSFER_SRC_BIT, VK_IMAGE_VIEW_TYPE_2D,
    VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, VK_PIPELINE_BIND_POINT_GRAPHICS, VK_POLYGON_MODE_FILL,
    VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, VK_QUEUE_FAMILY_IGNORED, VK_SAMPLE_COUNT_1_BIT,
    VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_VERTEX_BIT, VK_SHARING_MODE_EXCLUSIVE,
    VK_STRUCTURE_TYPE_DEPENDENCY_INFO, VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, VK_STRUCTURE_TYPE_RENDERING_INFO,
    VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, VK_SUCCESS, VkBufferImageCopy, VkClearColorValue,
    VkClearValue, VkCommandBuffer, VkComponentMapping, VkDependencyInfoImg, VkDeviceMemory,
    VkExtent2D, VkExtent3D, VkGraphicsPipelineCreateInfo, VkImage, VkImageCreateInfo,
    VkImageMemoryBarrier2, VkImageSubresourceLayers, VkImageSubresourceRange, VkImageView,
    VkImageViewCreateInfo, VkMemoryAllocateInfo, VkMemoryRequirements, VkOffset2D, VkOffset3D,
    VkPipeline, VkPipelineColorBlendAttachmentState, VkPipelineColorBlendStateCreateInfo,
    VkPipelineDynamicStateCreateInfo, VkPipelineInputAssemblyStateCreateInfo, VkPipelineLayout,
    VkPipelineLayoutCreateInfo, VkPipelineMultisampleStateCreateInfo,
    VkPipelineRasterizationStateCreateInfo, VkPipelineRenderingCreateInfo,
    VkPipelineShaderStageCreateInfo, VkPipelineVertexInputStateCreateInfo,
    VkPipelineViewportStateCreateInfo, VkPushConstantRange, VkRect2D, VkRenderingAttachmentInfo,
    VkRenderingInfo, VkShaderModule, VkShaderModuleCreateInfo, VkViewport,
};

pub struct RenderTarget {
    ctx: Arc<VkDeviceContext>,
    pub image: VkImage,
    pub memory: VkDeviceMemory,
    pub view: VkImageView,
    pub format: u32,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for RenderTarget {}
unsafe impl Sync for RenderTarget {}

impl RenderTarget {
    pub fn new_rgba8(ctx: Arc<VkDeviceContext>, width: u32, height: u32) -> Result<Self, VkError> {
        let format = VK_FORMAT_R8G8B8A8_UNORM;
        let img_ci = VkImageCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            imageType: VK_IMAGE_TYPE_2D,
            format,
            extent: VkExtent3D {
                width,
                height,
                depth: 1,
            },
            mipLevels: 1,
            arrayLayers: 1,
            samples: VK_SAMPLE_COUNT_1_BIT,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
                | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
                | VK_IMAGE_USAGE_SAMPLED_BIT,
            sharingMode: VK_SHARING_MODE_EXCLUSIVE,
            queueFamilyIndexCount: 0,
            pQueueFamilyIndices: null(),
            initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
        };
        let mut image: VkImage = 0;
        vk_check(
            unsafe { (ctx.fns.create_image)(ctx.device, &img_ci, null(), &mut image) },
            "vkCreateImage",
        )?;

        let mut req: VkMemoryRequirements = unsafe { std::mem::zeroed() };
        unsafe { (ctx.fns.get_image_memory_requirements)(ctx.device, image, &mut req) };
        let mem_type = match ctx.find_memory_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)
        {
            Ok(i) => i,
            Err(e) => {
                unsafe { (ctx.fns.destroy_image)(ctx.device, image, null()) };
                return Err(e);
            }
        };
        let alloc = VkMemoryAllocateInfo {
            sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            pNext: null(),
            allocationSize: req.size,
            memoryTypeIndex: mem_type,
        };
        let mut memory: VkDeviceMemory = 0;
        let res = unsafe { (ctx.fns.allocate_memory)(ctx.device, &alloc, null(), &mut memory) };
        if res != VK_SUCCESS {
            unsafe { (ctx.fns.destroy_image)(ctx.device, image, null()) };
            return Err(VkError::Vulkan {
                call: "vkAllocateMemory(image)",
                code: res,
            });
        }
        if let Err(e) = vk_check(
            unsafe { (ctx.fns.bind_image_memory)(ctx.device, image, memory, 0) },
            "vkBindImageMemory",
        ) {
            unsafe {
                (ctx.fns.free_memory)(ctx.device, memory, null());
                (ctx.fns.destroy_image)(ctx.device, image, null());
            }
            return Err(e);
        }

        let view_ci = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            pNext: null(),
            flags: 0,
            image,
            viewType: VK_IMAGE_VIEW_TYPE_2D,
            format,
            components: VkComponentMapping {
                r: VK_COMPONENT_SWIZZLE_IDENTITY,
                g: VK_COMPONENT_SWIZZLE_IDENTITY,
                b: VK_COMPONENT_SWIZZLE_IDENTITY,
                a: VK_COMPONENT_SWIZZLE_IDENTITY,
            },
            subresourceRange: VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                baseMipLevel: 0,
                levelCount: 1,
                baseArrayLayer: 0,
                layerCount: 1,
            },
        };
        let mut view: VkImageView = 0;
        if let Err(e) = vk_check(
            unsafe { (ctx.fns.create_image_view)(ctx.device, &view_ci, null(), &mut view) },
            "vkCreateImageView",
        ) {
            unsafe {
                (ctx.fns.free_memory)(ctx.device, memory, null());
                (ctx.fns.destroy_image)(ctx.device, image, null());
            }
            return Err(e);
        }

        Ok(Self {
            ctx,
            image,
            memory,
            view,
            format,
            width,
            height,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cmd_transition(
        &self,
        cmd: VkCommandBuffer,
        old_layout: u32,
        new_layout: u32,
        src_stage: u64,
        src_access: u64,
        dst_stage: u64,
        dst_access: u64,
    ) {
        let barrier = VkImageMemoryBarrier2 {
            sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2,
            pNext: null(),
            srcStageMask: src_stage,
            srcAccessMask: src_access,
            dstStageMask: dst_stage,
            dstAccessMask: dst_access,
            oldLayout: old_layout,
            newLayout: new_layout,
            srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
            dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
            image: self.image,
            subresourceRange: VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                baseMipLevel: 0,
                levelCount: 1,
                baseArrayLayer: 0,
                layerCount: 1,
            },
        };
        let dep = VkDependencyInfoImg {
            sType: VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
            pNext: null(),
            dependencyFlags: 0,
            memoryBarrierCount: 0,
            pMemoryBarriers: null(),
            bufferMemoryBarrierCount: 0,
            pBufferMemoryBarriers: null(),
            imageMemoryBarrierCount: 1,
            pImageMemoryBarriers: &barrier,
        };
        unsafe { (self.ctx.fns.cmd_pipeline_barrier2_img)(cmd, &dep) };
    }

    pub fn cmd_begin_rendering(&self, cmd: VkCommandBuffer, clear_rgba: [f32; 4]) {
        let att = VkRenderingAttachmentInfo {
            sType: VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
            pNext: null(),
            imageView: self.view,
            imageLayout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            resolveMode: 0,
            resolveImageView: 0,
            resolveImageLayout: 0,
            loadOp: VK_ATTACHMENT_LOAD_OP_CLEAR,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            clearValue: VkClearValue {
                color: VkClearColorValue {
                    float32: clear_rgba,
                },
            },
        };
        let info = VkRenderingInfo {
            sType: VK_STRUCTURE_TYPE_RENDERING_INFO,
            pNext: null(),
            flags: 0,
            renderArea: VkRect2D {
                offset: VkOffset2D { x: 0, y: 0 },
                extent: VkExtent2D {
                    width: self.width,
                    height: self.height,
                },
            },
            layerCount: 1,
            viewMask: 0,
            colorAttachmentCount: 1,
            pColorAttachments: &att,
            pDepthAttachment: null(),
            pStencilAttachment: null(),
        };
        unsafe { (self.ctx.fns.cmd_begin_rendering)(cmd, &info) };
    }

    pub fn cmd_end_rendering(&self, cmd: VkCommandBuffer) {
        unsafe { (self.ctx.fns.cmd_end_rendering)(cmd) };
    }

    pub fn cmd_copy_to_buffer(&self, cmd: VkCommandBuffer, dst: &BdaBuffer) {
        let region = VkBufferImageCopy {
            bufferOffset: 0,
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                mipLevel: 0,
                baseArrayLayer: 0,
                layerCount: 1,
            },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D {
                width: self.width,
                height: self.height,
                depth: 1,
            },
        };
        unsafe {
            (self.ctx.fns.cmd_copy_image_to_buffer)(
                cmd,
                self.image,
                VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                dst.buffer,
                1,
                &region,
            );
        }
    }
}

impl Drop for RenderTarget {
    fn drop(&mut self) {
        unsafe {
            (self.ctx.fns.destroy_image_view)(self.ctx.device, self.view, null());
            (self.ctx.fns.destroy_image)(self.ctx.device, self.image, null());
            (self.ctx.fns.free_memory)(self.ctx.device, self.memory, null());
        }
    }
}

pub struct GraphicsPipeline {
    ctx: Arc<VkDeviceContext>,
    vs_mod: VkShaderModule,
    fs_mod: VkShaderModule,
    pub layout: VkPipelineLayout,
    pub pipeline: VkPipeline,
    push_size: u32,
}

unsafe impl Send for GraphicsPipeline {}
unsafe impl Sync for GraphicsPipeline {}

impl GraphicsPipeline {
    pub fn from_spirv_dynamic(
        ctx: Arc<VkDeviceContext>,
        vs_words: &[u32],
        fs_words: &[u32],
        color_format: u32,
        push_constant_size: u32,
    ) -> Result<Self, VkError> {
        let make_mod = |words: &[u32]| -> Result<VkShaderModule, VkError> {
            let ci = VkShaderModuleCreateInfo {
                sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                pNext: null(),
                flags: 0,
                codeSize: std::mem::size_of_val(words),
                pCode: words.as_ptr(),
            };
            let mut m: VkShaderModule = 0;
            vk_check(
                unsafe { (ctx.fns.create_shader_module)(ctx.device, &ci, null(), &mut m) },
                "vkCreateShaderModule",
            )?;
            Ok(m)
        };

        let vs_mod = make_mod(vs_words)?;
        let fs_mod = match make_mod(fs_words) {
            Ok(m) => m,
            Err(e) => {
                unsafe { (ctx.fns.destroy_shader_module)(ctx.device, vs_mod, null()) };
                return Err(e);
            }
        };

        let pc_range = VkPushConstantRange {
            stageFlags: VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT,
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
            unsafe {
                (ctx.fns.destroy_shader_module)(ctx.device, fs_mod, null());
                (ctx.fns.destroy_shader_module)(ctx.device, vs_mod, null());
            }
            return Err(e);
        }

        let stages = [
            VkPipelineShaderStageCreateInfo {
                sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                pNext: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_VERTEX_BIT,
                module: vs_mod,
                pName: c"main".as_ptr(),
                pSpecializationInfo: null(),
            },
            VkPipelineShaderStageCreateInfo {
                sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                pNext: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_FRAGMENT_BIT,
                module: fs_mod,
                pName: c"main".as_ptr(),
                pSpecializationInfo: null(),
            },
        ];

        let vi = VkPipelineVertexInputStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            vertexBindingDescriptionCount: 0,
            pVertexBindingDescriptions: null(),
            vertexAttributeDescriptionCount: 0,
            pVertexAttributeDescriptions: null(),
        };
        let ia = VkPipelineInputAssemblyStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            topology: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
            primitiveRestartEnable: 0,
        };
        let vp = VkPipelineViewportStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            viewportCount: 1,
            pViewports: null(),
            scissorCount: 1,
            pScissors: null(),
        };
        let rs = VkPipelineRasterizationStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            depthClampEnable: 0,
            rasterizerDiscardEnable: 0,
            polygonMode: VK_POLYGON_MODE_FILL,
            cullMode: VK_CULL_MODE_NONE,
            frontFace: VK_FRONT_FACE_COUNTER_CLOCKWISE,
            depthBiasEnable: 0,
            depthBiasConstantFactor: 0.0,
            depthBiasClamp: 0.0,
            depthBiasSlopeFactor: 0.0,
            lineWidth: 1.0,
        };
        let ms = VkPipelineMultisampleStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            rasterizationSamples: VK_SAMPLE_COUNT_1_BIT,
            sampleShadingEnable: 0,
            minSampleShading: 0.0,
            pSampleMask: null(),
            alphaToCoverageEnable: 0,
            alphaToOneEnable: 0,
        };
        let blend_att = VkPipelineColorBlendAttachmentState {
            blendEnable: 0,
            srcColorBlendFactor: 0,
            dstColorBlendFactor: 0,
            colorBlendOp: 0,
            srcAlphaBlendFactor: 0,
            dstAlphaBlendFactor: 0,
            alphaBlendOp: 0,
            colorWriteMask: VK_COLOR_COMPONENT_RGBA,
        };
        let cb = VkPipelineColorBlendStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            logicOpEnable: 0,
            logicOp: 0,
            attachmentCount: 1,
            pAttachments: &blend_att,
            blendConstants: [0.0; 4],
        };
        let dyn_states = [VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR];
        let ds = VkPipelineDynamicStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            dynamicStateCount: 2,
            pDynamicStates: dyn_states.as_ptr(),
        };
        let rendering_ci = VkPipelineRenderingCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
            pNext: null(),
            viewMask: 0,
            colorAttachmentCount: 1,
            pColorAttachmentFormats: &color_format,
            depthAttachmentFormat: 0,
            stencilAttachmentFormat: 0,
        };
        let gp_ci = VkGraphicsPipelineCreateInfo {
            sType: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
            pNext: (&rendering_ci as *const VkPipelineRenderingCreateInfo).cast::<c_void>(),
            flags: 0,
            stageCount: 2,
            pStages: stages.as_ptr(),
            pVertexInputState: &vi,
            pInputAssemblyState: &ia,
            pTessellationState: null(),
            pViewportState: &vp,
            pRasterizationState: &rs,
            pMultisampleState: &ms,
            pDepthStencilState: null(),
            pColorBlendState: &cb,
            pDynamicState: &ds,
            layout,
            renderPass: 0,
            subpass: 0,
            basePipelineHandle: 0,
            basePipelineIndex: -1,
        };

        let mut pipeline: VkPipeline = 0;
        if let Err(e) = vk_check(
            unsafe {
                (ctx.fns.create_graphics_pipelines)(ctx.device, 0, 1, &gp_ci, null(), &mut pipeline)
            },
            "vkCreateGraphicsPipelines",
        ) {
            unsafe {
                (ctx.fns.destroy_pipeline_layout)(ctx.device, layout, null());
                (ctx.fns.destroy_shader_module)(ctx.device, fs_mod, null());
                (ctx.fns.destroy_shader_module)(ctx.device, vs_mod, null());
            }
            return Err(e);
        }

        Ok(Self {
            ctx,
            vs_mod,
            fs_mod,
            layout,
            pipeline,
            push_size: push_constant_size,
        })
    }

    fn cmd_bind_state(
        &self,
        cmd: VkCommandBuffer,
        pc: &ComputePushConstants,
        width: u32,
        height: u32,
    ) {
        let viewport = VkViewport {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
            minDepth: 0.0,
            maxDepth: 1.0,
        };
        let scissor = VkRect2D {
            offset: VkOffset2D { x: 0, y: 0 },
            extent: VkExtent2D { width, height },
        };
        unsafe {
            (self.ctx.fns.cmd_bind_pipeline)(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, self.pipeline);
            (self.ctx.fns.cmd_set_viewport)(cmd, 0, 1, &viewport);
            (self.ctx.fns.cmd_set_scissor)(cmd, 0, 1, &scissor);
            if self.push_size > 0 {
                (self.ctx.fns.cmd_push_constants)(
                    cmd,
                    self.layout,
                    VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT,
                    0,
                    self.push_size,
                    (pc as *const ComputePushConstants).cast::<c_void>(),
                );
            }
        }
    }

    pub fn cmd_bind_and_draw(
        &self,
        cmd: VkCommandBuffer,
        pc: &ComputePushConstants,
        vertex_count: u32,
        width: u32,
        height: u32,
    ) {
        self.cmd_bind_state(cmd, pc, width, height);
        unsafe {
            (self.ctx.fns.cmd_draw)(cmd, vertex_count, 1, 0, 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cmd_bind_and_draw_indirect(
        &self,
        cmd: VkCommandBuffer,
        pc: &ComputePushConstants,
        indirect_buf: &BdaBuffer,
        offset: u64,
        draw_count: u32,
        stride: u32,
        width: u32,
        height: u32,
    ) {
        self.cmd_bind_state(cmd, pc, width, height);
        unsafe {
            (self.ctx.fns.cmd_draw_indirect)(
                cmd,
                indirect_buf.buffer,
                offset,
                draw_count,
                stride,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cmd_bind_and_draw_indexed_indirect(
        &self,
        cmd: VkCommandBuffer,
        pc: &ComputePushConstants,
        indirect_buf: &BdaBuffer,
        offset: u64,
        draw_count: u32,
        stride: u32,
        width: u32,
        height: u32,
    ) {
        self.cmd_bind_state(cmd, pc, width, height);
        unsafe {
            (self.ctx.fns.cmd_draw_indexed_indirect)(
                cmd,
                indirect_buf.buffer,
                offset,
                draw_count,
                stride,
            );
        }
    }
}

impl Drop for GraphicsPipeline {
    fn drop(&mut self) {
        unsafe {
            (self.ctx.fns.destroy_pipeline)(self.ctx.device, self.pipeline, null());
            (self.ctx.fns.destroy_pipeline_layout)(self.ctx.device, self.layout, null());
            (self.ctx.fns.destroy_shader_module)(self.ctx.device, self.fs_mod, null());
            (self.ctx.fns.destroy_shader_module)(self.ctx.device, self.vs_mod, null());
        }
    }
}
