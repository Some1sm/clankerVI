//! Direct Vulkan 1.4 backend for VIctory-xmem (zero external runtime crates).

pub mod compute;
pub mod device;
pub mod ffi;
pub mod pool;

pub use compute::{ComputePipeline, ComputePushConstants};
pub use device::{BdaBuffer, VkDeviceContext};
pub use pool::ThreadCommandPool;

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
