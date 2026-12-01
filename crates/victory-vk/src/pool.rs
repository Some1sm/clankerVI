//! Lock-free per-thread command buffer pools for parallel recording.

use std::ptr::null;
use std::sync::Arc;

use crate::VkError;
use crate::device::{VkDeviceContext, vk_check};
use crate::ffi::{
    VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, VK_COMMAND_POOL_CREATE_TRANSIENT_BIT,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, VkCommandBuffer, VkCommandBufferAllocateInfo,
    VkCommandBufferBeginInfo, VkCommandPool, VkCommandPoolCreateInfo,
};

pub struct ThreadCommandPool {
    ctx: Arc<VkDeviceContext>,
    pool: VkCommandPool,
    buffers: Vec<VkCommandBuffer>,
    next_free: usize,
}

// SAFETY: Each pool is owned by one recording worker thread (`Send`, not `Sync`).
unsafe impl Send for ThreadCommandPool {}

impl ThreadCommandPool {
    pub fn new(ctx: Arc<VkDeviceContext>) -> Result<Self, VkError> {
        let ci = VkCommandPoolCreateInfo {
            sType: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            pNext: null(),
            flags: VK_COMMAND_POOL_CREATE_TRANSIENT_BIT
                | VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            queueFamilyIndex: ctx.queue_family_index,
        };
        let mut pool: VkCommandPool = 0;
        vk_check(
            unsafe { (ctx.fns.create_command_pool)(ctx.device, &ci, null(), &mut pool) },
            "vkCreateCommandPool",
        )?;
        Ok(Self {
            ctx,
            pool,
            buffers: Vec::new(),
            next_free: 0,
        })
    }

    pub fn reset(&mut self) -> Result<(), VkError> {
        vk_check(
            unsafe { (self.ctx.fns.reset_command_pool)(self.ctx.device, self.pool, 0) },
            "vkResetCommandPool",
        )?;
        self.next_free = 0;
        Ok(())
    }

    pub fn begin_primary(&mut self) -> Result<VkCommandBuffer, VkError> {
        let cmd = if self.next_free < self.buffers.len() {
            let b = self.buffers[self.next_free];
            self.next_free += 1;
            b
        } else {
            let alloc = VkCommandBufferAllocateInfo {
                sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                pNext: null(),
                commandPool: self.pool,
                level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                commandBufferCount: 1,
            };
            let mut cmd: VkCommandBuffer = std::ptr::null_mut();
            vk_check(
                unsafe {
                    (self.ctx.fns.allocate_command_buffers)(self.ctx.device, &alloc, &mut cmd)
                },
                "vkAllocateCommandBuffers",
            )?;
            self.buffers.push(cmd);
            self.next_free = self.buffers.len();
            cmd
        };

        let begin = VkCommandBufferBeginInfo {
            sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
            pNext: null(),
            flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
            pInheritanceInfo: null(),
        };
        vk_check(
            unsafe { (self.ctx.fns.begin_command_buffer)(cmd, &begin) },
            "vkBeginCommandBuffer",
        )?;
        Ok(cmd)
    }

    pub fn end(&self, cmd: VkCommandBuffer) -> Result<(), VkError> {
        vk_check(
            unsafe { (self.ctx.fns.end_command_buffer)(cmd) },
            "vkEndCommandBuffer",
        )
    }
}

impl Drop for ThreadCommandPool {
    fn drop(&mut self) {
        unsafe {
            (self.ctx.fns.destroy_command_pool)(self.ctx.device, self.pool, null());
        }
    }
}
