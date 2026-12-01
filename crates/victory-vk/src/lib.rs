//! Direct Vulkan 1.4 backend for VIctory-xmem (zero external runtime crates).

pub mod compute;
pub mod descriptors;
pub mod device;
pub mod encoder;
pub mod ffi;
pub mod playback;
pub mod pool;
pub mod render;
pub mod swapchain;

pub use compute::{ComputePipeline, ComputePushConstants};
pub use descriptors::BindlessHeap;
pub use device::{BdaBuffer, VkDeviceContext};
pub use encoder::{VkCommandEncoder, VkPipelineCache};
pub use playback::{VkCmd, VkCommandPlayer, VkPlaybackStats, VkResourceRegistry};
pub use pool::ThreadCommandPool;
pub use render::{
    DepthTarget, GraphicsPipeline, GraphicsPipelineDesc, RenderTarget, SampledTexture,
};
pub use swapchain::{SwapchainConfig, VkSwapchain};

#[derive(Debug, thiserror::Error)]
pub enum VkError {
    #[error("failed to load Vulkan loader: {0}")]
    Loader(String),
    #[error("no Vulkan 1.4 compute GPU found")]
    NoGpu,
    #[error("unsupported Vulkan capability: {0}")]
    Unsupported(String),
    #[error("Vulkan call `{call}` failed with VkResult({code})")]
    Vulkan { call: &'static str, code: i32 },
}
