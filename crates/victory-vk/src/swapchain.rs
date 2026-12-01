//! Swapchain presentation descriptors and WSI constants for `VK_KHR_swapchain`.

use crate::ffi::{
    VK_COLOR_SPACE_SRGB_NONLINEAR_KHR, VK_FORMAT_B8G8R8A8_UNORM,
    VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
    VK_PRESENT_MODE_FIFO_KHR, VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
    VkExtent2D, VkSurfaceKHR, VkSwapchainCreateInfoKHR, VkSwapchainKHR,
};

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
            pNext: std::ptr::null(),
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
            pQueueFamilyIndices: std::ptr::null(),
            preTransform: 1,
            compositeAlpha: 1,
            presentMode: self.present_mode,
            clipped: 1,
            oldSwapchain: old_swapchain,
        }
    }
}
