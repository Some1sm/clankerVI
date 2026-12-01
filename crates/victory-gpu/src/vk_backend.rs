//! Direct Vulkan 1.4 backend bridge (`VICTORY_BACKEND=vulkan`).

use std::sync::{Arc, OnceLock};

use victory_vk::{BindlessHeap, VkDeviceContext, VkPipelineCache};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuBackend {
    D3d12,
    VulkanExperimental,
}

impl GpuBackend {
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("vulkan") | Some("vk") | Some("vulkan-1.4") => Self::VulkanExperimental,
            _ => Self::D3d12,
        }
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::var("VICTORY_BACKEND").ok().as_deref())
    }
}

pub struct VulkanBackendState {
    pub ctx: Arc<VkDeviceContext>,
    pub heap: BindlessHeap,
    pub pipelines: VkPipelineCache,
}

static VK_STATE: OnceLock<Option<VulkanBackendState>> = OnceLock::new();

/// Initializes `victory-vk` when `VICTORY_BACKEND=vulkan` is requested.
/// Runs safely alongside the D3D12.X runtime without crashing the title on failure.
pub fn init_if_requested() -> Option<&'static VulkanBackendState> {
    if GpuBackend::from_env() != GpuBackend::VulkanExperimental {
        return None;
    }
    VK_STATE
        .get_or_init(|| match init_inner() {
            Ok(state) => {
                tracing::info!(
                    device = %state.ctx.device_name,
                    "victory-vk Vulkan 1.4 backend initialized (hybrid D3D12 compatibility active)"
                );
                Some(state)
            }
            Err(err) => {
                tracing::warn!(error = %err, "victory-vk Vulkan 1.4 init failed; continuing with D3D12");
                None
            }
        })
        .as_ref()
}

pub fn get() -> Option<&'static VulkanBackendState> {
    VK_STATE.get().and_then(|s| s.as_ref())
}

fn init_inner() -> Result<VulkanBackendState, victory_vk::VkError> {
    let ctx = VkDeviceContext::new_compute_only()?;
    let heap = BindlessHeap::new(Arc::clone(&ctx), 4096, 256)?;
    let pipelines = VkPipelineCache::new(Arc::clone(&ctx));
    Ok(VulkanBackendState {
        ctx,
        heap,
        pipelines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_backend_selection() {
        assert_eq!(GpuBackend::parse(None), GpuBackend::D3d12);
        assert_eq!(GpuBackend::parse(Some("d3d12")), GpuBackend::D3d12);
        assert_eq!(
            GpuBackend::parse(Some("vulkan")),
            GpuBackend::VulkanExperimental
        );
        assert_eq!(GpuBackend::parse(Some("VK")), GpuBackend::VulkanExperimental);
    }
}
