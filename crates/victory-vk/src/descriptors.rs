//! Vulkan 1.4 bindless descriptor heap (`UPDATE_AFTER_BIND` + `PARTIALLY_BOUND`).

use std::ffi::c_void;
use std::ptr::null;
use std::sync::Arc;

use crate::VkError;
use crate::device::{VkDeviceContext, vk_check};
use crate::ffi::{
    VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT, VK_DESCRIPTOR_BINDING_UPDATE_AFTER_BIND_BIT,
    VK_DESCRIPTOR_POOL_CREATE_UPDATE_AFTER_BIND_BIT, VK_DESCRIPTOR_SET_LAYOUT_CREATE_UPDATE_AFTER_BIND_POOL_BIT,
    VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, VK_DESCRIPTOR_TYPE_SAMPLER, VK_FILTER_LINEAR,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
    VK_SHADER_STAGE_ALL_GRAPHICS, VK_SHADER_STAGE_COMPUTE_BIT,
    VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
    VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, VkDescriptorImageInfo, VkDescriptorPool,
    VkDescriptorPoolCreateInfo, VkDescriptorPoolSize, VkDescriptorSet,
    VkDescriptorSetAllocateInfo, VkDescriptorSetLayout, VkDescriptorSetLayoutBinding,
    VkDescriptorSetLayoutBindingFlagsCreateInfo, VkDescriptorSetLayoutCreateInfo, VkImageView,
    VkSampler, VkSamplerCreateInfo, VkWriteDescriptorSet,
};

pub struct BindlessHeap {
    ctx: Arc<VkDeviceContext>,
    pub layout: VkDescriptorSetLayout,
    pub pool: VkDescriptorPool,
    pub set: VkDescriptorSet,
    pub max_images: u32,
    pub max_samplers: u32,
}

unsafe impl Send for BindlessHeap {}
unsafe impl Sync for BindlessHeap {}

impl BindlessHeap {
    pub fn new(
        ctx: Arc<VkDeviceContext>,
        max_images: u32,
        max_samplers: u32,
    ) -> Result<Self, VkError> {
        let stages = VK_SHADER_STAGE_ALL_GRAPHICS | VK_SHADER_STAGE_COMPUTE_BIT;
        let bindings = [
            VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptorType: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                descriptorCount: max_images,
                stageFlags: stages,
                pImmutableSamplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 1,
                descriptorType: VK_DESCRIPTOR_TYPE_SAMPLER,
                descriptorCount: max_samplers,
                stageFlags: stages,
                pImmutableSamplers: null(),
            },
        ];
        let flags = [
            VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT | VK_DESCRIPTOR_BINDING_UPDATE_AFTER_BIND_BIT,
            VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT | VK_DESCRIPTOR_BINDING_UPDATE_AFTER_BIND_BIT,
        ];
        let flags_ci = VkDescriptorSetLayoutBindingFlagsCreateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO,
            pNext: null(),
            bindingCount: 2,
            pBindingFlags: flags.as_ptr(),
        };
        let dsl_ci = VkDescriptorSetLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            pNext: (&flags_ci as *const VkDescriptorSetLayoutBindingFlagsCreateInfo)
                .cast::<c_void>(),
            flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_UPDATE_AFTER_BIND_POOL_BIT,
            bindingCount: 2,
            pBindings: bindings.as_ptr(),
        };
        let mut layout: VkDescriptorSetLayout = 0;
        vk_check(
            unsafe { (ctx.fns.create_descriptor_set_layout)(ctx.device, &dsl_ci, null(), &mut layout) },
            "vkCreateDescriptorSetLayout",
        )?;

        let pool_sizes = [
            VkDescriptorPoolSize {
                typ: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                descriptorCount: max_images,
            },
            VkDescriptorPoolSize {
                typ: VK_DESCRIPTOR_TYPE_SAMPLER,
                descriptorCount: max_samplers,
            },
        ];
        let pool_ci = VkDescriptorPoolCreateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            pNext: null(),
            flags: VK_DESCRIPTOR_POOL_CREATE_UPDATE_AFTER_BIND_BIT,
            maxSets: 1,
            poolSizeCount: 2,
            pPoolSizes: pool_sizes.as_ptr(),
        };
        let mut pool: VkDescriptorPool = 0;
        if let Err(e) = vk_check(
            unsafe { (ctx.fns.create_descriptor_pool)(ctx.device, &pool_ci, null(), &mut pool) },
            "vkCreateDescriptorPool",
        ) {
            unsafe { (ctx.fns.destroy_descriptor_set_layout)(ctx.device, layout, null()) };
            return Err(e);
        }

        let alloc_ci = VkDescriptorSetAllocateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            pNext: null(),
            descriptorPool: pool,
            descriptorSetCount: 1,
            pSetLayouts: &layout,
        };
        let mut set: VkDescriptorSet = 0;
        if let Err(e) = vk_check(
            unsafe { (ctx.fns.allocate_descriptor_sets)(ctx.device, &alloc_ci, &mut set) },
            "vkAllocateDescriptorSets",
        ) {
            unsafe {
                (ctx.fns.destroy_descriptor_pool)(ctx.device, pool, null());
                (ctx.fns.destroy_descriptor_set_layout)(ctx.device, layout, null());
            }
            return Err(e);
        }

        Ok(Self {
            ctx,
            layout,
            pool,
            set,
            max_images,
            max_samplers,
        })
    }

    pub fn update_sampled_image(&self, slot: u32, image_view: VkImageView) {
        let info = VkDescriptorImageInfo {
            sampler: 0,
            imageView: image_view,
            imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
        };
        let write = VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            pNext: null(),
            dstSet: self.set,
            dstBinding: 0,
            dstArrayElement: slot,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
            pImageInfo: &info,
            pBufferInfo: null(),
            pTexelBufferView: null(),
        };
        unsafe { (self.ctx.fns.update_descriptor_sets)(self.ctx.device, 1, &write, 0, null()) };
    }

    pub fn update_sampler(&self, slot: u32, sampler: VkSampler) {
        let info = VkDescriptorImageInfo {
            sampler,
            imageView: 0,
            imageLayout: 0,
        };
        let write = VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            pNext: null(),
            dstSet: self.set,
            dstBinding: 1,
            dstArrayElement: slot,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_SAMPLER,
            pImageInfo: &info,
            pBufferInfo: null(),
            pTexelBufferView: null(),
        };
        unsafe { (self.ctx.fns.update_descriptor_sets)(self.ctx.device, 1, &write, 0, null()) };
    }

    pub fn create_linear_sampler(&self) -> Result<VkSampler, VkError> {
        let ci = VkSamplerCreateInfo {
            sType: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
            pNext: null(),
            flags: 0,
            magFilter: VK_FILTER_LINEAR,
            minFilter: VK_FILTER_LINEAR,
            mipmapMode: 1,
            addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            mipLodBias: 0.0,
            anisotropyEnable: 0,
            maxAnisotropy: 1.0,
            compareEnable: 0,
            compareOp: 0,
            minLod: 0.0,
            maxLod: 16.0,
            borderColor: 0,
            unnormalizedCoordinates: 0,
        };
        let mut sampler: VkSampler = 0;
        vk_check(
            unsafe { (self.ctx.fns.create_sampler)(self.ctx.device, &ci, null(), &mut sampler) },
            "vkCreateSampler",
        )?;
        Ok(sampler)
    }

    pub fn destroy_sampler(&self, sampler: VkSampler) {
        unsafe { (self.ctx.fns.destroy_sampler)(self.ctx.device, sampler, null()) };
    }
}

impl Drop for BindlessHeap {
    fn drop(&mut self) {
        unsafe {
            (self.ctx.fns.destroy_descriptor_pool)(self.ctx.device, self.pool, null());
            (self.ctx.fns.destroy_descriptor_set_layout)(self.ctx.device, self.layout, null());
        }
    }
}
