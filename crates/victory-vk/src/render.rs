//! Vulkan 1.4 `dynamicRendering` targets (zero renderpass/framebuffer objects) & graphics pipelines.

use std::ffi::c_void;
use std::ptr::null;
use std::sync::Arc;

use crate::VkError;
use crate::compute::ComputePushConstants;
use crate::device::{BdaBuffer, VkDeviceContext, vk_check};
use crate::ffi::{
    VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_READ_BIT, VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_2_SHADER_READ_BIT, VK_ACCESS_2_TRANSFER_WRITE_BIT, VK_ATTACHMENT_LOAD_OP_CLEAR,
    VK_ATTACHMENT_STORE_OP_STORE, VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA, VK_BLEND_FACTOR_SRC_ALPHA,
    VK_BLEND_OP_ADD, VK_COLOR_COMPONENT_RGBA, VK_COMPARE_OP_LESS_OR_EQUAL,
    VK_COMPONENT_SWIZZLE_IDENTITY, VK_CULL_MODE_NONE, VK_DYNAMIC_STATE_SCISSOR,
    VK_DYNAMIC_STATE_VIEWPORT, VK_FORMAT_D32_SFLOAT, VK_FORMAT_R8G8B8A8_UNORM,
    VK_FRONT_FACE_COUNTER_CLOCKWISE, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_ASPECT_DEPTH_BIT,
    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_OPTIMAL,
    VK_IMAGE_TYPE_2D, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
    VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, VK_IMAGE_USAGE_SAMPLED_BIT,
    VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_IMAGE_USAGE_TRANSFER_SRC_BIT, VK_IMAGE_VIEW_TYPE_2D,
    VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, VK_PIPELINE_BIND_POINT_GRAPHICS,
    VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT, VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT,
    VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT, VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
    VK_PIPELINE_STAGE_2_TRANSFER_BIT, VK_POLYGON_MODE_FILL, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
    VK_QUEUE_FAMILY_IGNORED, VK_SAMPLE_COUNT_1_BIT, VK_SHADER_STAGE_FRAGMENT_BIT,
    VK_SHADER_STAGE_VERTEX_BIT, VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
    VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2, VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
    VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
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
    VkClearDepthStencilValue, VkClearValue, VkCommandBuffer, VkComponentMapping,
    VkDependencyInfoImg, VkDescriptorSet, VkDescriptorSetLayout, VkDeviceMemory, VkExtent2D,
    VkExtent3D, VkFlags, VkGraphicsPipelineCreateInfo, VkImage, VkImageCreateInfo,
    VkImageMemoryBarrier2, VkImageSubresourceLayers, VkImageSubresourceRange, VkImageView,
    VkImageViewCreateInfo, VkMemoryAllocateInfo, VkMemoryRequirements, VkOffset2D, VkOffset3D,
    VkPipeline, VkPipelineColorBlendAttachmentState, VkPipelineColorBlendStateCreateInfo,
    VkPipelineDepthStencilStateCreateInfo, VkPipelineDynamicStateCreateInfo,
    VkPipelineInputAssemblyStateCreateInfo, VkPipelineLayout, VkPipelineLayoutCreateInfo,
    VkPipelineMultisampleStateCreateInfo, VkPipelineRasterizationStateCreateInfo,
    VkPipelineRenderingCreateInfo, VkPipelineShaderStageCreateInfo,
    VkPipelineVertexInputStateCreateInfo, VkPipelineViewportStateCreateInfo, VkPushConstantRange,
    VkRect2D, VkRenderingAttachmentInfo, VkRenderingInfo, VkShaderModule,
    VkShaderModuleCreateInfo, VkStencilOpState, VkViewport,
};

fn alloc_device_image_and_view(
    ctx: &VkDeviceContext,
    format: u32,
    usage: VkFlags,
    aspect: VkFlags,
    width: u32,
    height: u32,
) -> Result<(VkImage, VkDeviceMemory, VkImageView), VkError> {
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
        usage,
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
            aspectMask: aspect,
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

    Ok((image, memory, view))
}

#[allow(clippy::too_many_arguments)]
fn transition_image_aspect(
    ctx: &VkDeviceContext,
    cmd: VkCommandBuffer,
    image: VkImage,
    aspect: VkFlags,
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
        image,
        subresourceRange: VkImageSubresourceRange {
            aspectMask: aspect,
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
    unsafe { (ctx.fns.cmd_pipeline_barrier2_img)(cmd, &dep) };
}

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
        let usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
            | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
            | VK_IMAGE_USAGE_SAMPLED_BIT;
        let (image, memory, view) = alloc_device_image_and_view(
            &ctx,
            format,
            usage,
            VK_IMAGE_ASPECT_COLOR_BIT,
            width,
            height,
        )?;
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
        transition_image_aspect(
            &self.ctx,
            cmd,
            self.image,
            VK_IMAGE_ASPECT_COLOR_BIT,
            old_layout,
            new_layout,
            src_stage,
            src_access,
            dst_stage,
            dst_access,
        );
    }

    pub fn cmd_begin_rendering(&self, cmd: VkCommandBuffer, clear_rgba: [f32; 4]) {
        cmd_begin_rendering_mrt(&self.ctx, cmd, self.width, self.height, &[(self, clear_rgba)], None);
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

pub struct DepthTarget {
    ctx: Arc<VkDeviceContext>,
    pub image: VkImage,
    pub memory: VkDeviceMemory,
    pub view: VkImageView,
    pub format: u32,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for DepthTarget {}
unsafe impl Sync for DepthTarget {}

impl DepthTarget {
    pub fn new_d32f(ctx: Arc<VkDeviceContext>, width: u32, height: u32) -> Result<Self, VkError> {
        let format = VK_FORMAT_D32_SFLOAT;
        let usage = VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
        let (image, memory, view) = alloc_device_image_and_view(
            &ctx,
            format,
            usage,
            VK_IMAGE_ASPECT_DEPTH_BIT,
            width,
            height,
        )?;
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

    pub fn cmd_transition_to_attachment(&self, cmd: VkCommandBuffer) {
        transition_image_aspect(
            &self.ctx,
            cmd,
            self.image,
            VK_IMAGE_ASPECT_DEPTH_BIT,
            VK_IMAGE_LAYOUT_UNDEFINED,
            VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
            0,
            VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT
                | VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT,
            VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_READ_BIT
                | VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
        );
    }
}

impl Drop for DepthTarget {
    fn drop(&mut self) {
        unsafe {
            (self.ctx.fns.destroy_image_view)(self.ctx.device, self.view, null());
            (self.ctx.fns.destroy_image)(self.ctx.device, self.image, null());
            (self.ctx.fns.free_memory)(self.ctx.device, self.memory, null());
        }
    }
}

pub struct SampledTexture {
    ctx: Arc<VkDeviceContext>,
    pub image: VkImage,
    pub memory: VkDeviceMemory,
    pub view: VkImageView,
    pub format: u32,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for SampledTexture {}
unsafe impl Sync for SampledTexture {}

impl SampledTexture {
    pub fn new_rgba8(ctx: Arc<VkDeviceContext>, width: u32, height: u32) -> Result<Self, VkError> {
        let format = VK_FORMAT_R8G8B8A8_UNORM;
        let usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
        let (image, memory, view) = alloc_device_image_and_view(
            &ctx,
            format,
            usage,
            VK_IMAGE_ASPECT_COLOR_BIT,
            width,
            height,
        )?;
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

    pub fn cmd_upload_from_buffer(&self, cmd: VkCommandBuffer, staging: &BdaBuffer) {
        transition_image_aspect(
            &self.ctx,
            cmd,
            self.image,
            VK_IMAGE_ASPECT_COLOR_BIT,
            VK_IMAGE_LAYOUT_UNDEFINED,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
            0,
            VK_PIPELINE_STAGE_2_TRANSFER_BIT,
            VK_ACCESS_2_TRANSFER_WRITE_BIT,
        );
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
            (self.ctx.fns.cmd_copy_buffer_to_image)(
                cmd,
                staging.buffer,
                self.image,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                1,
                &region,
            );
        }
        transition_image_aspect(
            &self.ctx,
            cmd,
            self.image,
            VK_IMAGE_ASPECT_COLOR_BIT,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            VK_PIPELINE_STAGE_2_TRANSFER_BIT,
            VK_ACCESS_2_TRANSFER_WRITE_BIT,
            VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT,
            VK_ACCESS_2_SHADER_READ_BIT,
        );
    }
}

impl Drop for SampledTexture {
    fn drop(&mut self) {
        unsafe {
            (self.ctx.fns.destroy_image_view)(self.ctx.device, self.view, null());
            (self.ctx.fns.destroy_image)(self.ctx.device, self.image, null());
            (self.ctx.fns.free_memory)(self.ctx.device, self.memory, null());
        }
    }
}

pub fn cmd_begin_rendering_mrt(
    ctx: &VkDeviceContext,
    cmd: VkCommandBuffer,
    width: u32,
    height: u32,
    color_attachments: &[(&RenderTarget, [f32; 4])],
    depth: Option<(&DepthTarget, f32)>,
) {
    let color_infos: Vec<VkRenderingAttachmentInfo> = color_attachments
        .iter()
        .map(|(rt, clear)| VkRenderingAttachmentInfo {
            sType: VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
            pNext: null(),
            imageView: rt.view,
            imageLayout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            resolveMode: 0,
            resolveImageView: 0,
            resolveImageLayout: 0,
            loadOp: VK_ATTACHMENT_LOAD_OP_CLEAR,
            storeOp: VK_ATTACHMENT_STORE_OP_STORE,
            clearValue: VkClearValue {
                color: VkClearColorValue { float32: *clear },
            },
        })
        .collect();
    let depth_info = depth.map(|(dt, clear_d)| VkRenderingAttachmentInfo {
        sType: VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO,
        pNext: null(),
        imageView: dt.view,
        imageLayout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        resolveMode: 0,
        resolveImageView: 0,
        resolveImageLayout: 0,
        loadOp: VK_ATTACHMENT_LOAD_OP_CLEAR,
        storeOp: VK_ATTACHMENT_STORE_OP_STORE,
        clearValue: VkClearValue {
            depthStencil: VkClearDepthStencilValue {
                depth: clear_d,
                stencil: 0,
            },
        },
    });
    let info = VkRenderingInfo {
        sType: VK_STRUCTURE_TYPE_RENDERING_INFO,
        pNext: null(),
        flags: 0,
        renderArea: VkRect2D {
            offset: VkOffset2D { x: 0, y: 0 },
            extent: VkExtent2D { width, height },
        },
        layerCount: 1,
        viewMask: 0,
        colorAttachmentCount: color_infos.len() as u32,
        pColorAttachments: if color_infos.is_empty() {
            null()
        } else {
            color_infos.as_ptr()
        },
        pDepthAttachment: depth_info
            .as_ref()
            .map_or(null(), |d| d as *const VkRenderingAttachmentInfo),
        pStencilAttachment: null(),
    };
    unsafe { (ctx.fns.cmd_begin_rendering)(cmd, &info) };
}

pub fn cmd_end_rendering_any(ctx: &VkDeviceContext, cmd: VkCommandBuffer) {
    unsafe { (ctx.fns.cmd_end_rendering)(cmd) };
}

#[derive(Clone, Copy)]
pub struct GraphicsPipelineDesc<'a> {
    pub color_formats: &'a [u32],
    pub depth_format: Option<u32>,
    pub descriptor_set_layouts: &'a [VkDescriptorSetLayout],
    pub depth_test: bool,
    pub depth_write: bool,
    pub cull_mode: VkFlags,
    pub blend_enable: bool,
    pub push_constant_size: u32,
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
        let formats = [color_format];
        Self::from_desc(
            ctx,
            vs_words,
            fs_words,
            &GraphicsPipelineDesc {
                color_formats: &formats,
                depth_format: None,
                descriptor_set_layouts: &[],
                depth_test: false,
                depth_write: false,
                cull_mode: VK_CULL_MODE_NONE,
                blend_enable: false,
                push_constant_size,
            },
        )
    }

    pub fn from_desc(
        ctx: Arc<VkDeviceContext>,
        vs_words: &[u32],
        fs_words: &[u32],
        desc: &GraphicsPipelineDesc<'_>,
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
            size: desc.push_constant_size,
        };
        let pl_ci = VkPipelineLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            pNext: null(),
            flags: 0,
            setLayoutCount: desc.descriptor_set_layouts.len() as u32,
            pSetLayouts: if desc.descriptor_set_layouts.is_empty() {
                null()
            } else {
                desc.descriptor_set_layouts.as_ptr()
            },
            pushConstantRangeCount: u32::from(desc.push_constant_size > 0),
            pPushConstantRanges: if desc.push_constant_size > 0 {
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
            cullMode: desc.cull_mode,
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
        let dss = VkPipelineDepthStencilStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            depthTestEnable: u32::from(desc.depth_test),
            depthWriteEnable: u32::from(desc.depth_write),
            depthCompareOp: VK_COMPARE_OP_LESS_OR_EQUAL,
            depthBoundsTestEnable: 0,
            stencilTestEnable: 0,
            front: VkStencilOpState::default(),
            back: VkStencilOpState::default(),
            minDepthBounds: 0.0,
            maxDepthBounds: 1.0,
        };
        let blend_att = VkPipelineColorBlendAttachmentState {
            blendEnable: u32::from(desc.blend_enable),
            srcColorBlendFactor: VK_BLEND_FACTOR_SRC_ALPHA,
            dstColorBlendFactor: VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            colorBlendOp: VK_BLEND_OP_ADD,
            srcAlphaBlendFactor: VK_BLEND_FACTOR_SRC_ALPHA,
            dstAlphaBlendFactor: VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            alphaBlendOp: VK_BLEND_OP_ADD,
            colorWriteMask: VK_COLOR_COMPONENT_RGBA,
        };
        let blend_atts = vec![blend_att; desc.color_formats.len()];
        let cb = VkPipelineColorBlendStateCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            logicOpEnable: 0,
            logicOp: 0,
            attachmentCount: blend_atts.len() as u32,
            pAttachments: if blend_atts.is_empty() {
                null()
            } else {
                blend_atts.as_ptr()
            },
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
            colorAttachmentCount: desc.color_formats.len() as u32,
            pColorAttachmentFormats: if desc.color_formats.is_empty() {
                null()
            } else {
                desc.color_formats.as_ptr()
            },
            depthAttachmentFormat: desc.depth_format.unwrap_or(0),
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
            pDepthStencilState: (&dss as *const VkPipelineDepthStencilStateCreateInfo).cast::<c_void>(),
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
            push_size: desc.push_constant_size,
        })
    }

    pub fn cmd_bind_descriptor_set(&self, cmd: VkCommandBuffer, set: VkDescriptorSet) {
        unsafe {
            (self.ctx.fns.cmd_bind_descriptor_sets)(
                cmd,
                VK_PIPELINE_BIND_POINT_GRAPHICS,
                self.layout,
                0,
                1,
                &set,
                0,
                null(),
            );
        }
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
