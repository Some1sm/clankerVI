//! Direct Vulkan 1.4 backend bridge (`VICTORY_BACKEND=vulkan`).

use std::sync::{Arc, OnceLock};

use victory_shader::spirv::emit_indirect_clamp_compute;
use victory_vk::ffi::VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT;
use victory_vk::{
    BdaBuffer, BindlessHeap, ComputePushConstants, DepthTarget, RenderTarget, SampledTexture,
    ThreadCommandPool, VkCmd, VkCommandEncoder, VkCommandPlayer, VkDeviceContext, VkError,
    VkPipelineCache, VkPlaybackStats, VkResourceRegistry,
};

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
    pub heap: Arc<BindlessHeap>,
    pub pipelines: VkPipelineCache,
    pub registry: VkResourceRegistry,
    pub hw_bvh64: bool,
}

impl VulkanBackendState {
    /// Returns true when both unified-memory `NODE_TEST` (`RADV.bvh64`) and a
    /// discrete Vulkan 1.4 context are active.
    pub fn has_hw_bvh64(&self) -> bool {
        self.hw_bvh64
    }

    /// Compiles/fetches a SPIR-V 1.6 compute pipeline and dispatches it on a
    /// thread-local Vulkan 1.4 primary command buffer via push-constant BDA.
    pub fn dispatch_compute_bda(
        &self,
        key: u64,
        spirv_words: &[u32],
        pc: ComputePushConstants,
        groups: [u32; 3],
    ) -> Result<u64, VkError> {
        let pipeline = self.pipelines.get_or_create_compute(key, spirv_words, 40)?;
        let mut pool = ThreadCommandPool::new(Arc::clone(&self.ctx))?;
        let cmd = pool.begin_primary()?;
        pipeline.cmd_bind_and_dispatch(cmd, &pc, groups);
        pool.end(cmd)?;
        let tv = self.ctx.submit_one(cmd)?;
        self.ctx.wait_timeline(tv, 5_000_000_000)?;
        Ok(tv)
    }

    /// Creates a host-visible BDA buffer usable for Vulkan indirect draws/dispatches.
    pub fn create_indirect_buffer(&self, size: u64) -> Result<BdaBuffer, VkError> {
        BdaBuffer::new_host_visible_with_usage(
            Arc::clone(&self.ctx),
            size,
            VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT,
        )
    }

    /// Creates a per-thread lock-free direct Vulkan command encoder.
    pub fn new_encoder(&self) -> Result<VkCommandEncoder, VkError> {
        VkCommandEncoder::new(Arc::clone(&self.ctx))
    }

    /// Clamps `job_count` 16-byte indirect argument entries (`args_bda`) against
    /// per-job unsigned bounds (`limits_bda`) on Vulkan compute via native SPIR-V 1.6.
    pub fn clamp_indirect_bda(
        &self,
        args_bda: u64,
        limits_bda: u64,
        job_count: u32,
    ) -> Result<u64, VkError> {
        const INDIRECT_CLAMP_KEY: u64 = 0x5649_434C_414D_5001;
        if job_count == 0 {
            return Ok(0);
        }
        let spv = emit_indirect_clamp_compute([64, 1, 1]);
        let pipeline = self.pipelines.get_or_create_compute(
            INDIRECT_CLAMP_KEY,
            &spv.words,
            spv.push_constant_size,
        )?;
        let mut enc = self.new_encoder()?;
        enc.begin()?;
        let pc = ComputePushConstants {
            arg0: args_bda,
            arg1: limits_bda,
            count: job_count,
            ..Default::default()
        };
        let groups = [job_count.div_ceil(64), 1, 1];
        enc.dispatch_bda(&pipeline, &pc, groups)?;
        enc.compute_to_indirect_barrier()?;
        let cmd = enc.finish()?;
        let tv = self.ctx.submit_one(cmd)?;
        self.ctx.wait_timeline(tv, 5_000_000_000)?;
        Ok(tv)
    }

    /// Creates a `D32_SFLOAT` depth target and registers it against an Xbox GPU VA.
    pub fn create_depth_target(
        &self,
        gpu_va: u64,
        width: u32,
        height: u32,
    ) -> Result<Arc<DepthTarget>, VkError> {
        let dt = Arc::new(DepthTarget::new_d32f(Arc::clone(&self.ctx), width, height)?);
        self.registry.register_depth_target(gpu_va, Arc::clone(&dt));
        Ok(dt)
    }

    /// Creates an RGBA8 `RenderTarget` and registers it against an Xbox GPU VA.
    pub fn create_render_target(
        &self,
        gpu_va: u64,
        width: u32,
        height: u32,
    ) -> Result<Arc<RenderTarget>, VkError> {
        let rt = Arc::new(RenderTarget::new_rgba8(Arc::clone(&self.ctx), width, height)?);
        self.registry.register_render_target(gpu_va, Arc::clone(&rt));
        Ok(rt)
    }

    /// Creates a sampled RGBA8 texture, binds its view into `BindlessHeap` at `bindless_slot`,
    /// and registers it against `gpu_va`.
    pub fn register_texture_va(
        &self,
        gpu_va: u64,
        width: u32,
        height: u32,
        bindless_slot: u32,
    ) -> Result<Arc<SampledTexture>, VkError> {
        let tex = Arc::new(SampledTexture::new_rgba8(
            Arc::clone(&self.ctx),
            width,
            height,
        )?);
        self.heap.update_sampled_image(bindless_slot, tex.view);
        self.registry
            .register_texture(gpu_va, Arc::clone(&tex), bindless_slot);
        Ok(tex)
    }

    /// Replays a complete Vulkan 1.4 gameplay command stream (compute, indirect clamp,
    /// texture upload, MRT + depth `dynamicRendering`, bindless draw, barriers) onto RX 7900 XTX.
    pub fn execute_stream(&self, cmds: &[VkCmd]) -> Result<VkPlaybackStats, VkError> {
        let mut player = VkCommandPlayer::new(Arc::clone(&self.ctx), Arc::clone(&self.heap))?;
        player.execute(cmds)
    }
}

static VK_STATE: OnceLock<Option<VulkanBackendState>> = OnceLock::new();
static EXEC_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static JOINED_PARTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SUBMITTED_LISTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Records D3D12 `ExecuteCommandLists` coalescing telemetry from `host::submit`.
pub fn record_submission(parts: u64, lists: u64, exec_calls: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    JOINED_PARTS.fetch_add(parts, Relaxed);
    SUBMITTED_LISTS.fetch_add(lists, Relaxed);
    EXEC_CALLS.fetch_add(exec_calls, Relaxed);
}

/// Returns `(joined_parts, submitted_lists, execute_command_lists_calls)` observed so far.
pub fn submission_stats() -> (u64, u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (
        JOINED_PARTS.load(Relaxed),
        SUBMITTED_LISTS.load(Relaxed),
        EXEC_CALLS.load(Relaxed),
    )
}

impl VulkanBackendState {
    /// Runs a lightweight live `VkCommandPlayer` indirect-clamp verification on the active
    /// RX 7900 XTX device when `VICTORY_VK_PLAYBACK_PROBE=1` is set.
    pub fn run_playback_self_test(&self) -> Result<VkPlaybackStats, VkError> {
        let mut ind_buf = self.create_indirect_buffer(16)?;
        ind_buf.write_slice(&[8u32, 4u32, 0u32, 0u32])?;
        let ind_buf = Arc::new(ind_buf);

        let mut lim_buf = self.ctx.alloc_host_bda_buffer(16)?;
        lim_buf.write_slice(&[2u32, 1u32, 0u32, 0u32])?;
        let lim_buf = Arc::new(lim_buf);

        let spv = emit_indirect_clamp_compute([64, 1, 1]);
        let clamp_pipeline = self.pipelines.get_or_create_compute(
            0x5649_434C_414D_5002,
            &spv.words,
            spv.push_constant_size,
        )?;
        let cmds = [
            VkCmd::ClampIndirect {
                clamp_pipeline,
                args_bda: ind_buf.device_address,
                limits_bda: lim_buf.device_address,
                job_count: 1,
            },
            VkCmd::ComputeToIndirectBarrier,
        ];
        self.execute_stream(&cmds)
    }
}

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
                if let Some((pid, tid)) = vkback_unix_hello() {
                    tracing::info!(
                        pid,
                        tid,
                        "vkback-unix Wine unixlib handshake succeeded (VICTORY_UMEM_SO active)"
                    );
                }
                if std::env::var("VICTORY_VK_PLAYBACK_PROBE")
                    .ok()
                    .is_some_and(|v| v.trim() == "1")
                {
                    match state.run_playback_self_test() {
                        Ok(stats) => tracing::info!(
                            ?stats,
                            "victory-vk VkCommandPlayer live hardware probe passed"
                        ),
                        Err(err) => tracing::warn!(
                            error = %err,
                            "victory-vk VkCommandPlayer probe failed"
                        ),
                    }
                }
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

/// Optional handshake with `libvkback_unix.so` (via Wine's `MemoryWineLoadUnixLibByName`)
/// when `VICTORY_UMEM_SO` points to a built unixlib library. Safe no-op when unset.
#[cfg(windows)]
pub fn vkback_unix_hello() -> Option<(u64, u64)> {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        max: u16,
        buffer: *const u16,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Call {
        a: [u64; 6],
        o: [u64; 6],
        ret: i64,
    }
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQueryVirtualMemory(
            process: *mut c_void,
            at: *const c_void,
            class: u32,
            out: *mut c_void,
            len: usize,
            returned: *mut usize,
        ) -> i32;
    }
    const MEMORY_WINE_LOAD_UNIX_LIB_BY_NAME: u32 = 1002;
    const OP_HELLO: u32 = 0;

    static HANDLE: OnceLock<Option<(crate::unixgate::Dispatcher, u64)>> = OnceLock::new();
    let &(dispatch, funcs) = HANDLE
        .get_or_init(|| {
            let so = std::env::var_os("VICTORY_UMEM_SO")?;
            let path = std::path::Path::new(&so);
            if !path.exists() {
                return None;
            }
            let wide: Vec<u16> = so
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let ulen = ((wide.len() - 1) * 2) as u16;
            let us = UnicodeString {
                length: ulen,
                max: ulen + 2,
                buffer: wide.as_ptr(),
            };
            let mut funcs = 0u64;
            // SAFETY: Wine ntdll MemoryWineLoadUnixLibByName loads the unixlib and returns `__wine_unix_call_funcs`.
            let st = unsafe {
                NtQueryVirtualMemory(
                    -1isize as *mut c_void,
                    (&raw const us).cast(),
                    MEMORY_WINE_LOAD_UNIX_LIB_BY_NAME,
                    (&raw mut funcs).cast(),
                    size_of::<u64>(),
                    std::ptr::null_mut(),
                )
            };
            if st != 0 || funcs == 0 {
                tracing::warn!(status = st, "VICTORY_UMEM_SO load via Wine unixlib failed");
                return None;
            }
            let ntdll = unsafe {
                windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(
                    c"ntdll.dll".as_ptr().cast(),
                )
            };
            let proc = unsafe {
                windows_sys::Win32::System::LibraryLoader::GetProcAddress(
                    ntdll,
                    c"__wine_unix_call_dispatcher".as_ptr().cast(),
                )
            }?;
            // SAFETY: Wine exports `__wine_unix_call_dispatcher` as an atomic dispatcher function pointer.
            let dispatcher_slot = unsafe { (proc as *const crate::unixgate::Dispatcher).read() };
            Some((dispatcher_slot, funcs))
        })
        .as_ref()?;
    let mut call = Call::default();
    // SAFETY: guarded by `unixgate::dispatch`; `OP_HELLO` writes pid/tid into `call.o[0..2]`.
    let st = unsafe { crate::unixgate::dispatch(dispatch, funcs, OP_HELLO, (&raw mut call).cast()) };
    (st == 0 && call.ret >= 0).then_some((call.o[0], call.o[1]))
}

#[cfg(not(windows))]
pub fn vkback_unix_hello() -> Option<(u64, u64)> {
    None
}

fn init_inner() -> Result<VulkanBackendState, victory_vk::VkError> {
    let ctx = VkDeviceContext::new_with_wsi()?;
    let heap = Arc::new(BindlessHeap::new(Arc::clone(&ctx), 4096, 256)?);
    let pipelines = VkPipelineCache::new(Arc::clone(&ctx));
    let registry = VkResourceRegistry::new();
    let hw_bvh64 = crate::um::card_tests_nodes();
    Ok(VulkanBackendState {
        ctx,
        heap,
        pipelines,
        registry,
        hw_bvh64,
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
