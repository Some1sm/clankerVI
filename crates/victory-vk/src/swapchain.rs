//! Swapchain presentation descriptors, WSI constants, and runtime `VkSwapchain` for `VK_KHR_swapchain`.

use std::ptr::null;
use std::sync::Arc;

use crate::VkError;
use crate::device::{VkDeviceContext, vk_check};
use crate::ffi::{
    VK_COLOR_SPACE_SRGB_NONLINEAR_KHR, VK_COMPONENT_SWIZZLE_IDENTITY, VK_FORMAT_B8G8R8A8_UNORM,
    VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
    VK_IMAGE_USAGE_TRANSFER_SRC_BIT, VK_IMAGE_VIEW_TYPE_2D, VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PRESENT_MODE_FIFO_KHR, VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
    VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO,
    VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, VkCommandBuffer, VkComponentMapping, VkExtent2D,
    VkImage, VkImageSubresourceRange, VkImageView, VkImageViewCreateInfo, VkPresentInfoKHR,
    VkSemaphore, VkSemaphoreSubmitInfo, VkSurfaceKHR, VkSwapchainCreateInfoKHR, VkSwapchainKHR,
    WsiDeviceFns,
};

const FRAMES_IN_FLIGHT: usize = 2;

#[derive(Debug, Clone, Copy)]
pub struct SwapchainConfig {
    pub width: u32,
    pub height: u32,
    pub min_image_count: u32,
    pub format: u32,
    pub present_mode: u32,
}

impl Default for SwapchainConfig {
    fn default() -> Self {
        Self {
            width: 2560,
            height: 1440,
            min_image_count: 3,
            format: VK_FORMAT_B8G8R8A8_UNORM,
            present_mode: VK_PRESENT_MODE_FIFO_KHR,
        }
    }
}

impl SwapchainConfig {
    pub fn to_create_info(
        self,
        surface: VkSurfaceKHR,
        old_swapchain: VkSwapchainKHR,
    ) -> VkSwapchainCreateInfoKHR {
        VkSwapchainCreateInfoKHR {
            sType: VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
            pNext: null(),
            flags: 0,
            surface,
            minImageCount: self.min_image_count,
            imageFormat: self.format,
            imageColorSpace: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
            imageExtent: VkExtent2D {
                width: self.width,
                height: self.height,
            },
            imageArrayLayers: 1,
            imageUsage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
            imageSharingMode: VK_SHARING_MODE_EXCLUSIVE,
            queueFamilyIndexCount: 0,
            pQueueFamilyIndices: null(),
            preTransform: 1,
            compositeAlpha: 1,
            presentMode: self.present_mode,
            clipped: 1,
            oldSwapchain: old_swapchain,
        }
    }
}

/// Live `VK_KHR_swapchain` instance managing swapchain images, views, and per-frame binary sync.
pub struct VkSwapchain {
    ctx: Arc<VkDeviceContext>,
    wsi: WsiDeviceFns,
    swapchain: VkSwapchainKHR,
    config: SwapchainConfig,
    images: Vec<VkImage>,
    views: Vec<VkImageView>,
    acquire_sems: Vec<VkSemaphore>,
    present_sems: Vec<VkSemaphore>,
    frame_index: usize,
}

unsafe impl Send for VkSwapchain {}
unsafe impl Sync for VkSwapchain {}

impl VkSwapchain {
    pub fn new(
        ctx: Arc<VkDeviceContext>,
        surface: VkSurfaceKHR,
        config: SwapchainConfig,
        old_swapchain: VkSwapchainKHR,
    ) -> Result<Self, VkError> {
        let wsi = unsafe { WsiDeviceFns::load(ctx.loader(), ctx.instance(), ctx.device) }
            .map_err(VkError::Unsupported)?;
        let ci = config.to_create_info(surface, old_swapchain);
        let mut swapchain: VkSwapchainKHR = 0;
        vk_check(
            unsafe { (wsi.create_swapchain_khr)(ctx.device, &ci, null(), &mut swapchain) },
            "vkCreateSwapchainKHR",
        )?;

        let mut count = 0u32;
        vk_check(
            unsafe { (wsi.get_swapchain_images_khr)(ctx.device, swapchain, &mut count, null::<VkImage>().cast_mut()) },
            "vkGetSwapchainImagesKHR(count)",
        )?;
        let mut images = vec![0u64; count as usize];
        vk_check(
            unsafe {
                (wsi.get_swapchain_images_khr)(ctx.device, swapchain, &mut count, images.as_mut_ptr())
            },
            "vkGetSwapchainImagesKHR",
        )?;

        let mut views = Vec::with_capacity(images.len());
        for &image in &images {
            let view_ci = VkImageViewCreateInfo {
                sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
                pNext: null(),
                flags: 0,
                image,
                viewType: VK_IMAGE_VIEW_TYPE_2D,
                format: config.format,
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
            vk_check(
                unsafe { (ctx.fns.create_image_view)(ctx.device, &view_ci, null(), &mut view) },
                "vkCreateImageView(swapchain)",
            )?;
            views.push(view);
        }

        let mut acquire_sems = Vec::with_capacity(FRAMES_IN_FLIGHT);
        let mut present_sems = Vec::with_capacity(FRAMES_IN_FLIGHT);
        for _ in 0..FRAMES_IN_FLIGHT {
            acquire_sems.push(ctx.create_binary_semaphore()?);
            present_sems.push(ctx.create_binary_semaphore()?);
        }

        Ok(Self {
            ctx,
            wsi,
            swapchain,
            config,
            images,
            views,
            acquire_sems,
            present_sems,
            frame_index: 0,
        })
    }

    pub fn handle(&self) -> VkSwapchainKHR {
        self.swapchain
    }

    pub fn extent(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    pub fn image(&self, index: u32) -> Option<VkImage> {
        self.images.get(index as usize).copied()
    }

    pub fn image_view(&self, index: u32) -> Option<VkImageView> {
        self.views.get(index as usize).copied()
    }

    pub fn acquire_next_image(&self, timeout_ns: u64) -> Result<u32, VkError> {
        let mut index = 0u32;
        vk_check(
            unsafe {
                (self.wsi.acquire_next_image_khr)(
                    self.ctx.device,
                    self.swapchain,
                    timeout_ns,
                    self.acquire_sems[self.frame_index],
                    0,
                    &mut index,
                )
            },
            "vkAcquireNextImageKHR",
        )?;
        Ok(index)
    }

    pub fn submit_and_present(&mut self, cmds: &[VkCommandBuffer], image_index: u32) -> Result<u64, VkError> {
        let slot = self.frame_index;
        let wait = VkSemaphoreSubmitInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO,
            pNext: null(),
            semaphore: self.acquire_sems[slot],
            value: 0,
            stageMask: VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
            deviceIndex: 0,
        };
        let signal = VkSemaphoreSubmitInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO,
            pNext: null(),
            semaphore: self.present_sems[slot],
            value: 0,
            stageMask: VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
            deviceIndex: 0,
        };
        let tv = self.ctx.submit_with_semaphores(cmds, &[wait], &[signal])?;
        let present = VkPresentInfoKHR {
            sType: VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
            pNext: null(),
            waitSemaphoreCount: 1,
            pWaitSemaphores: &self.present_sems[slot],
            swapchainCount: 1,
            pSwapchains: &self.swapchain,
            pImageIndices: &image_index,
            pResults: std::ptr::null_mut(),
        };
        vk_check(
            unsafe { (self.wsi.queue_present_khr)(self.ctx.queue, &present) },
            "vkQueuePresentKHR",
        )?;
        self.frame_index = (self.frame_index + 1) % FRAMES_IN_FLIGHT;
        Ok(tv)
    }
}

impl Drop for VkSwapchain {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.ctx.fns.device_wait_idle)(self.ctx.device);
            for &sem in self.acquire_sems.iter().chain(self.present_sems.iter()) {
                self.ctx.destroy_semaphore(sem);
            }
            for &view in &self.views {
                (self.ctx.fns.destroy_image_view)(self.ctx.device, view, null());
            }
            (self.wsi.destroy_swapchain_khr)(self.ctx.device, self.swapchain, null());
        }
    }
}
