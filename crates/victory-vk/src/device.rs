//! Direct Vulkan 1.4 device context, timeline semaphore queue, and BDA buffers.

use std::ffi::{CStr, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::VkError;
use crate::ffi::{
    DeviceFns, PFN_vkCreateDevice, PFN_vkCreateInstance, PFN_vkDestroyInstance,
    PFN_vkEnumerateInstanceVersion, PFN_vkEnumeratePhysicalDevices,
    PFN_vkGetPhysicalDeviceMemoryProperties, PFN_vkGetPhysicalDeviceProperties,
    PFN_vkGetPhysicalDeviceQueueFamilyProperties, VK_API_VERSION_1_4,
    VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
    VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
    VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU,
    VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, VK_QUEUE_COMPUTE_BIT, VK_QUEUE_GRAPHICS_BIT,
    VK_SEMAPHORE_TYPE_TIMELINE, VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_APPLICATION_INFO,
    VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO, VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
    VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
    VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_4_FEATURES, VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
    VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO, VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
    VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO_2, VK_SUCCESS, VK_TRUE,
    VkApplicationInfo, VkBuffer, VkBufferCreateInfo, VkBufferDeviceAddressInfo, VkCommandBuffer,
    VkCommandBufferSubmitInfo, VkDevice, VkDeviceCreateInfo, VkDeviceMemory,
    VkDeviceQueueCreateInfo, VkInstance, VkInstanceCreateInfo, VkMemoryAllocateFlagsInfo,
    VkMemoryAllocateInfo, VkMemoryRequirements, VkPhysicalDevice, VkPhysicalDeviceMemoryProperties,
    VkPhysicalDevicePropertiesBuf, VkPhysicalDeviceVulkan12Features,
    VkPhysicalDeviceVulkan13Features, VkPhysicalDeviceVulkan14Features, VkQueue,
    VkQueueFamilyProperties, VkSemaphore, VkSemaphoreCreateInfo, VkSemaphoreSubmitInfo,
    VkSemaphoreTypeCreateInfo, VkSemaphoreWaitInfo, VkSubmitInfo2, VulkanLoader,
};

pub struct VkDeviceContext {
    _loader: VulkanLoader,
    instance: VkInstance,
    destroy_instance: PFN_vkDestroyInstance,
    pub physical_device: VkPhysicalDevice,
    pub device: VkDevice,
    pub fns: DeviceFns,
    pub queue: VkQueue,
    pub queue_family_index: u32,
    pub device_name: String,
    pub api_version: u32,
    memory_props: VkPhysicalDeviceMemoryProperties,
    timeline_sem: VkSemaphore,
    next_timeline_value: AtomicU64,
    queue_lock: Mutex<()>,
}

// SAFETY: Vulkan handles and entry points are thread-safe when externally
// synchronized on queue submission (`queue_lock`).
unsafe impl Send for VkDeviceContext {}
// SAFETY: Queue submissions synchronize through `queue_lock`; device creation/allocation calls are thread-safe per Vulkan spec.
unsafe impl Sync for VkDeviceContext {}

impl VkDeviceContext {
    /// Creates a Vulkan 1.4 context targeting the preferred discrete GPU (or first compute-capable GPU)
    /// with `bufferDeviceAddress`, `timelineSemaphore`, `synchronization2`, and `dynamicRendering`.
    pub fn new_compute_only() -> Result<Arc<Self>, VkError> {
        Self::new_internal(false)
    }

    /// Initializes Vulkan 1.4 with WSI extensions (`VK_KHR_surface` + platform surface +
    /// `VK_KHR_swapchain`) when available, falling back cleanly to `new_compute_only()` on headless ICDs.
    pub fn new_with_wsi() -> Result<Arc<Self>, VkError> {
        Self::new_internal(true).or_else(|_| Self::new_internal(false))
    }

    fn new_internal(enable_wsi: bool) -> Result<Arc<Self>, VkError> {
        let loader = VulkanLoader::open().map_err(VkError::Loader)?;

        let enum_ver: PFN_vkEnumerateInstanceVersion = unsafe {
            loader
                .instance_fn(null_mut(), c"vkEnumerateInstanceVersion")
                .map_err(VkError::Loader)?
        };
        let mut inst_ver = 0u32;
        vk_check(unsafe { enum_ver(&mut inst_ver) }, "vkEnumerateInstanceVersion")?;
        if inst_ver < VK_API_VERSION_1_4 {
            return Err(VkError::Unsupported(format!(
                "Vulkan 1.4 loader/driver required, found {}.{}.{}",
                (inst_ver >> 22) & 0x7f,
                (inst_ver >> 12) & 0x3ff,
                inst_ver & 0xfff
            )));
        }

        let create_instance: PFN_vkCreateInstance = unsafe {
            loader
                .instance_fn(null_mut(), c"vkCreateInstance")
                .map_err(VkError::Loader)?
        };

        let app_info = VkApplicationInfo {
            sType: VK_STRUCTURE_TYPE_APPLICATION_INFO,
            pNext: null(),
            pApplicationName: c"VIctory-xmem".as_ptr(),
            applicationVersion: 1,
            pEngineName: c"victory-vk".as_ptr(),
            engineVersion: 1,
            apiVersion: VK_API_VERSION_1_4,
        };
        #[cfg(windows)]
        let inst_exts: [*const i8; 2] = [
            c"VK_KHR_surface".as_ptr(),
            c"VK_KHR_win32_surface".as_ptr(),
        ];
        #[cfg(not(windows))]
        let inst_exts: [*const i8; 1] = [c"VK_KHR_surface".as_ptr()];
        let inst_ci = VkInstanceCreateInfo {
            sType: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            pApplicationInfo: &app_info,
            enabledLayerCount: 0,
            ppEnabledLayerNames: null(),
            enabledExtensionCount: if enable_wsi { inst_exts.len() as u32 } else { 0 },
            ppEnabledExtensionNames: if enable_wsi { inst_exts.as_ptr() } else { null() },
        };
        let mut instance: VkInstance = null_mut();
        vk_check(
            unsafe { create_instance(&inst_ci, null(), &mut instance) },
            "vkCreateInstance",
        )?;

        let destroy_instance: PFN_vkDestroyInstance = unsafe {
            loader
                .instance_fn(instance, c"vkDestroyInstance")
                .map_err(VkError::Loader)?
        };
        let res = Self::init_with_instance(loader, instance, destroy_instance, enable_wsi);
        if res.is_err() {
            unsafe { destroy_instance(instance, null()) };
        }
        res
    }

    fn init_with_instance(
        loader: VulkanLoader,
        instance: VkInstance,
        destroy_instance: PFN_vkDestroyInstance,
        enable_wsi: bool,
    ) -> Result<Arc<Self>, VkError> {
        let enum_phys: PFN_vkEnumeratePhysicalDevices = unsafe {
            loader
                .instance_fn(instance, c"vkEnumeratePhysicalDevices")
                .map_err(VkError::Loader)?
        };
        let get_props: PFN_vkGetPhysicalDeviceProperties = unsafe {
            loader
                .instance_fn(instance, c"vkGetPhysicalDeviceProperties")
                .map_err(VkError::Loader)?
        };
        let get_mem_props: PFN_vkGetPhysicalDeviceMemoryProperties = unsafe {
            loader
                .instance_fn(instance, c"vkGetPhysicalDeviceMemoryProperties")
                .map_err(VkError::Loader)?
        };
        let get_q_props: PFN_vkGetPhysicalDeviceQueueFamilyProperties = unsafe {
            loader
                .instance_fn(instance, c"vkGetPhysicalDeviceQueueFamilyProperties")
                .map_err(VkError::Loader)?
        };
        let create_device: PFN_vkCreateDevice = unsafe {
            loader
                .instance_fn(instance, c"vkCreateDevice")
                .map_err(VkError::Loader)?
        };

        let mut dev_count = 0u32;
        vk_check(
            unsafe { enum_phys(instance, &mut dev_count, null_mut()) },
            "vkEnumeratePhysicalDevices(count)",
        )?;
        if dev_count == 0 {
            return Err(VkError::NoGpu);
        }
        let mut devices = vec![null_mut(); dev_count as usize];
        vk_check(
            unsafe { enum_phys(instance, &mut dev_count, devices.as_mut_ptr()) },
            "vkEnumeratePhysicalDevices(list)",
        )?;

        let mut chosen: Option<(VkPhysicalDevice, u32, String, u32)> = None;
        for &pdev in &devices {
            // SAFETY: Zeroed POD buffer matches C `VkPhysicalDeviceProperties` prefix.
            let mut props: VkPhysicalDevicePropertiesBuf = unsafe { std::mem::zeroed() };
            unsafe { get_props(pdev, &mut props) };
            let name = unsafe { CStr::from_ptr(props.deviceName.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            if props.apiVersion < VK_API_VERSION_1_4 {
                continue;
            }
            let mut qcount = 0u32;
            unsafe { get_q_props(pdev, &mut qcount, null_mut()) };
            if qcount == 0 {
                continue;
            }
            let mut qprops: Vec<VkQueueFamilyProperties> =
                (0..qcount).map(|_| unsafe { std::mem::zeroed() }).collect();
            unsafe { get_q_props(pdev, &mut qcount, qprops.as_mut_ptr()) };

            let qfam = qprops
                .iter()
                .position(|q| {
                    q.queueCount > 0
                        && (q.queueFlags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT))
                            == (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)
                })
                .or_else(|| {
                    qprops
                        .iter()
                        .position(|q| q.queueCount > 0 && (q.queueFlags & VK_QUEUE_COMPUTE_BIT) != 0)
                });
            let Some(qfam_idx) = qfam else { continue };
            let is_discrete = props.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU;
            if is_discrete || chosen.is_none() {
                chosen = Some((pdev, qfam_idx as u32, name, props.apiVersion));
                if is_discrete {
                    break;
                }
            }
        }

        let (physical_device, queue_family_index, device_name, api_version) =
            chosen.ok_or(VkError::NoGpu)?;

        let mut memory_props: VkPhysicalDeviceMemoryProperties = unsafe { std::mem::zeroed() };
        unsafe { get_mem_props(physical_device, &mut memory_props) };

        let mut feat14: VkPhysicalDeviceVulkan14Features = unsafe { std::mem::zeroed() };
        feat14.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_4_FEATURES;

        let mut feat13: VkPhysicalDeviceVulkan13Features = unsafe { std::mem::zeroed() };
        feat13.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES;
        feat13.pNext = (&mut feat14 as *mut VkPhysicalDeviceVulkan14Features).cast::<c_void>();
        feat13.synchronization2 = VK_TRUE;
        feat13.dynamicRendering = VK_TRUE;
        feat13.maintenance4 = VK_TRUE;

        let mut feat12: VkPhysicalDeviceVulkan12Features = unsafe { std::mem::zeroed() };
        feat12.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES;
        feat12.pNext = (&mut feat13 as *mut VkPhysicalDeviceVulkan13Features).cast::<c_void>();
        feat12.timelineSemaphore = VK_TRUE;
        feat12.bufferDeviceAddress = VK_TRUE;
        feat12.scalarBlockLayout = VK_TRUE;
        feat12.descriptorIndexing = VK_TRUE;
        feat12.descriptorBindingSampledImageUpdateAfterBind = VK_TRUE;
        feat12.descriptorBindingStorageBufferUpdateAfterBind = VK_TRUE;
        feat12.descriptorBindingPartiallyBound = VK_TRUE;
        feat12.descriptorBindingVariableDescriptorCount = VK_TRUE;
        feat12.runtimeDescriptorArray = VK_TRUE;
        feat12.shaderSampledImageArrayNonUniformIndexing = VK_TRUE;

        let prio = 1.0f32;
        let q_ci = VkDeviceQueueCreateInfo {
            sType: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            queueFamilyIndex: queue_family_index,
            queueCount: 1,
            pQueuePriorities: &prio,
        };
        let dev_exts: [*const i8; 1] = [c"VK_KHR_swapchain".as_ptr()];
        let dev_ci = VkDeviceCreateInfo {
            sType: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            pNext: (&mut feat12 as *mut VkPhysicalDeviceVulkan12Features).cast::<c_void>(),
            flags: 0,
            queueCreateInfoCount: 1,
            pQueueCreateInfos: &q_ci,
            enabledLayerCount: 0,
            ppEnabledLayerNames: null(),
            enabledExtensionCount: if enable_wsi { dev_exts.len() as u32 } else { 0 },
            ppEnabledExtensionNames: if enable_wsi { dev_exts.as_ptr() } else { null() },
            pEnabledFeatures: null(),
        };

        let mut device: VkDevice = null_mut();
        vk_check(
            unsafe { create_device(physical_device, &dev_ci, null(), &mut device) },
            "vkCreateDevice",
        )?;

        let fns = match unsafe { DeviceFns::load(&loader, instance, device) } {
            Ok(f) => f,
            Err(e) => return Err(VkError::Loader(e)),
        };
        let mut queue: VkQueue = null_mut();
        unsafe { (fns.get_device_queue)(device, queue_family_index, 0, &mut queue) };

        let sem_type_ci = VkSemaphoreTypeCreateInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
            pNext: null(),
            semaphoreType: VK_SEMAPHORE_TYPE_TIMELINE,
            initialValue: 0,
        };
        let sem_ci = VkSemaphoreCreateInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            pNext: (&sem_type_ci as *const VkSemaphoreTypeCreateInfo).cast::<c_void>(),
            flags: 0,
        };
        let mut timeline_sem: VkSemaphore = 0;
        let sem_res = unsafe { (fns.create_semaphore)(device, &sem_ci, null(), &mut timeline_sem) };
        if sem_res != VK_SUCCESS {
            unsafe { (fns.destroy_device)(device, null()) };
            return Err(VkError::Vulkan {
                call: "vkCreateSemaphore",
                code: sem_res,
            });
        }

        tracing::info!(
            device = %device_name,
            queue_family = queue_family_index,
            "victory-vk initialized Vulkan 1.4 context (BDA + timelineSemaphore + sync2)"
        );

        Ok(Arc::new(Self {
            _loader: loader,
            instance,
            destroy_instance,
            physical_device,
            device,
            fns,
            queue,
            queue_family_index,
            device_name,
            api_version,
            memory_props,
            timeline_sem,
            next_timeline_value: AtomicU64::new(1),
            queue_lock: Mutex::new(()),
        }))
    }

    pub fn find_memory_type(&self, type_bits: u32, required: u32) -> Result<u32, VkError> {
        for idx in 0..self.memory_props.memoryTypeCount {
            if (type_bits & (1u32 << idx)) != 0
                && (self.memory_props.memoryTypes[idx as usize].propertyFlags & required)
                    == required
            {
                return Ok(idx);
            }
        }
        Err(VkError::Unsupported(format!(
            "no memory type matching bits={type_bits:#x} flags={required:#x}"
        )))
    }

    /// Returns the raw Vulkan loader handle for dynamic extension lookups.
    pub fn loader(&self) -> &VulkanLoader {
        &self._loader
    }

    /// Returns the raw `VkInstance` handle.
    pub fn instance(&self) -> VkInstance {
        self.instance
    }

    /// Allocates a host-visible, coherent, BDA-enabled storage buffer mapped persistently.
    pub fn alloc_host_bda_buffer(self: &Arc<Self>, size: u64) -> Result<BdaBuffer, VkError> {
        BdaBuffer::new(
            Arc::clone(self),
            size,
            VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
        )
    }

    /// Creates a standard binary semaphore for WSI swapchain acquire/present sync.
    pub fn create_binary_semaphore(&self) -> Result<VkSemaphore, VkError> {
        let ci = VkSemaphoreCreateInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            pNext: null(),
            flags: 0,
        };
        let mut sem: VkSemaphore = 0;
        vk_check(
            unsafe { (self.fns.create_semaphore)(self.device, &ci, null(), &mut sem) },
            "vkCreateSemaphore",
        )?;
        Ok(sem)
    }

    /// Destroys a semaphore created on this device.
    pub fn destroy_semaphore(&self, sem: VkSemaphore) {
        if sem != 0 {
            unsafe { (self.fns.destroy_semaphore)(self.device, sem, null()) };
        }
    }

    /// Submits one command buffer using `vkQueueSubmit2` and returns the signaled timeline value.
    pub fn submit_one(&self, cmd: VkCommandBuffer) -> Result<u64, VkError> {
        self.submit_batch(&[cmd])
    }

    /// Submits a slice of command buffers in one `vkQueueSubmit2` batch and returns the timeline value.
    pub fn submit_batch(&self, cmds: &[VkCommandBuffer]) -> Result<u64, VkError> {
        self.submit_with_semaphores(cmds, &[], &[])
    }

    /// Submits command buffers with additional wait and signal semaphores alongside the device timeline.
    pub fn submit_with_semaphores(
        &self,
        cmds: &[VkCommandBuffer],
        waits: &[VkSemaphoreSubmitInfo],
        signals: &[VkSemaphoreSubmitInfo],
    ) -> Result<u64, VkError> {
        let cb_infos: Vec<VkCommandBufferSubmitInfo> = cmds
            .iter()
            .map(|&cmd| VkCommandBufferSubmitInfo {
                sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO,
                pNext: null(),
                commandBuffer: cmd,
                deviceIndex: 0,
            })
            .collect();

        let _guard = self.queue_lock.lock().expect("queue lock poisoned");
        let signal_value = self.next_timeline_value.fetch_add(1, Ordering::Relaxed);
        let mut all_signals = Vec::with_capacity(1 + signals.len());
        all_signals.push(VkSemaphoreSubmitInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO,
            pNext: null(),
            semaphore: self.timeline_sem,
            value: signal_value,
            stageMask: VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
            deviceIndex: 0,
        });
        for s in signals {
            all_signals.push(VkSemaphoreSubmitInfo {
                sType: s.sType,
                pNext: s.pNext,
                semaphore: s.semaphore,
                value: s.value,
                stageMask: s.stageMask,
                deviceIndex: s.deviceIndex,
            });
        }
        let submit = VkSubmitInfo2 {
            sType: VK_STRUCTURE_TYPE_SUBMIT_INFO_2,
            pNext: null(),
            flags: 0,
            waitSemaphoreInfoCount: waits.len() as u32,
            pWaitSemaphoreInfos: if waits.is_empty() {
                null()
            } else {
                waits.as_ptr()
            },
            commandBufferInfoCount: cb_infos.len() as u32,
            pCommandBufferInfos: cb_infos.as_ptr(),
            signalSemaphoreInfoCount: all_signals.len() as u32,
            pSignalSemaphoreInfos: all_signals.as_ptr(),
        };
        vk_check(
            unsafe { (self.fns.queue_submit2)(self.queue, 1, &submit, 0) },
            "vkQueueSubmit2",
        )?;
        Ok(signal_value)
    }

    /// Blocks until the device timeline semaphore reaches at least `value`.
    pub fn wait_timeline(&self, value: u64, timeout_ns: u64) -> Result<(), VkError> {
        let wait_info = VkSemaphoreWaitInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
            pNext: null(),
            flags: 0,
            semaphoreCount: 1,
            pSemaphores: &self.timeline_sem,
            pValues: &value,
        };
        vk_check(
            unsafe { (self.fns.wait_semaphores)(self.device, &wait_info, timeout_ns) },
            "vkWaitSemaphores",
        )
    }
}

impl Drop for VkDeviceContext {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fns.device_wait_idle)(self.device);
            (self.fns.destroy_semaphore)(self.device, self.timeline_sem, null());
            (self.fns.destroy_device)(self.device, null());
            (self.destroy_instance)(self.instance, null());
        }
    }
}

pub struct BdaBuffer {
    ctx: Arc<VkDeviceContext>,
    pub buffer: VkBuffer,
    pub memory: VkDeviceMemory,
    pub size: u64,
    pub device_address: u64,
    mapped: *mut u8,
}

// SAFETY: Host mapping points to coherent memory synchronized by timeline waits / caller ownership.
unsafe impl Send for BdaBuffer {}
// SAFETY: Concurrent reads of immutable device address / buffer handle are safe.
unsafe impl Sync for BdaBuffer {}

impl BdaBuffer {
    pub fn new(ctx: Arc<VkDeviceContext>, size: u64, memory_flags: u32) -> Result<Self, VkError> {
        Self::new_with_usage(ctx, size, memory_flags, 0)
    }

    /// Allocates a host-visible, coherent, BDA-enabled buffer with additional usage flags
    /// (such as `VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT` or `VK_BUFFER_USAGE_INDEX_BUFFER_BIT`).
    pub fn new_host_visible_with_usage(
        ctx: Arc<VkDeviceContext>,
        size: u64,
        extra_usage: u32,
    ) -> Result<Self, VkError> {
        Self::new_with_usage(
            ctx,
            size,
            VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
            extra_usage,
        )
    }

    pub fn new_with_usage(
        ctx: Arc<VkDeviceContext>,
        size: u64,
        memory_flags: u32,
        extra_usage: u32,
    ) -> Result<Self, VkError> {
        let alloc_size = size.max(4);
        let buf_ci = VkBufferCreateInfo {
            sType: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            pNext: null(),
            flags: 0,
            size: alloc_size,
            usage: VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
                | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT
                | VK_BUFFER_USAGE_TRANSFER_SRC_BIT
                | VK_BUFFER_USAGE_TRANSFER_DST_BIT
                | extra_usage,
            sharingMode: VK_SHARING_MODE_EXCLUSIVE,
            queueFamilyIndexCount: 0,
            pQueueFamilyIndices: null(),
        };
        let mut buffer: VkBuffer = 0;
        vk_check(
            unsafe { (ctx.fns.create_buffer)(ctx.device, &buf_ci, null(), &mut buffer) },
            "vkCreateBuffer",
        )?;

        let mut req: VkMemoryRequirements = unsafe { std::mem::zeroed() };
        unsafe { (ctx.fns.get_buffer_memory_requirements)(ctx.device, buffer, &mut req) };
        let mem_type = match ctx.find_memory_type(req.memoryTypeBits, memory_flags) {
            Ok(idx) => idx,
            Err(e) => {
                unsafe { (ctx.fns.destroy_buffer)(ctx.device, buffer, null()) };
                return Err(e);
            }
        };

        let flags_info = VkMemoryAllocateFlagsInfo {
            sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
            pNext: null(),
            flags: VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT,
            deviceMask: 0,
        };
        let alloc_info = VkMemoryAllocateInfo {
            sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            pNext: (&flags_info as *const VkMemoryAllocateFlagsInfo).cast::<c_void>(),
            allocationSize: req.size,
            memoryTypeIndex: mem_type,
        };
        let mut memory: VkDeviceMemory = 0;
        let alloc_res =
            unsafe { (ctx.fns.allocate_memory)(ctx.device, &alloc_info, null(), &mut memory) };
        if alloc_res != VK_SUCCESS {
            unsafe { (ctx.fns.destroy_buffer)(ctx.device, buffer, null()) };
            return Err(VkError::Vulkan {
                call: "vkAllocateMemory",
                code: alloc_res,
            });
        }

        if let Err(e) = vk_check(
            unsafe { (ctx.fns.bind_buffer_memory)(ctx.device, buffer, memory, 0) },
            "vkBindBufferMemory",
        ) {
            unsafe {
                (ctx.fns.free_memory)(ctx.device, memory, null());
                (ctx.fns.destroy_buffer)(ctx.device, buffer, null());
            }
            return Err(e);
        }

        let mut mapped: *mut c_void = null_mut();
        if (memory_flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) != 0 {
            vk_check(
                unsafe { (ctx.fns.map_memory)(ctx.device, memory, 0, alloc_size, 0, &mut mapped) },
                "vkMapMemory",
            )?;
        }

        let bda_info = VkBufferDeviceAddressInfo {
            sType: VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO,
            pNext: null(),
            buffer,
        };
        let device_address = unsafe { (ctx.fns.get_buffer_device_address)(ctx.device, &bda_info) };

        Ok(Self {
            ctx,
            buffer,
            memory,
            size: alloc_size,
            device_address,
            mapped: mapped.cast::<u8>(),
        })
    }

    pub fn write_slice<T: Copy>(&mut self, src: &[T]) -> Result<(), VkError> {
        let bytes = std::mem::size_of_val(src);
        if self.mapped.is_null() {
            return Err(VkError::Unsupported("buffer is not host mapped".into()));
        }
        if bytes as u64 > self.size {
            return Err(VkError::Unsupported("write_slice exceeds buffer size".into()));
        }
        // SAFETY: Both buffers do not overlap, mapped pointer is valid for `self.size` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr().cast::<u8>(), self.mapped, bytes);
        }
        Ok(())
    }

    pub fn read_slice<T: Copy + Default>(&self, count: usize) -> Result<Vec<T>, VkError> {
        let bytes = count * std::mem::size_of::<T>();
        if self.mapped.is_null() {
            return Err(VkError::Unsupported("buffer is not host mapped".into()));
        }
        if bytes as u64 > self.size {
            return Err(VkError::Unsupported("read_slice exceeds buffer size".into()));
        }
        let mut out = vec![T::default(); count];
        // SAFETY: Coherent host mapping holds up-to-date data after timeline wait.
        unsafe {
            std::ptr::copy_nonoverlapping(self.mapped, out.as_mut_ptr().cast::<u8>(), bytes);
        }
        Ok(out)
    }
}

impl Drop for BdaBuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.mapped.is_null() {
                (self.ctx.fns.unmap_memory)(self.ctx.device, self.memory);
            }
            (self.ctx.fns.destroy_buffer)(self.ctx.device, self.buffer, null());
            (self.ctx.fns.free_memory)(self.ctx.device, self.memory, null());
        }
    }
}

pub(crate) fn vk_check(code: i32, call: &'static str) -> Result<(), VkError> {
    if code == VK_SUCCESS {
        Ok(())
    } else {
        Err(VkError::Vulkan { call, code })
    }
}
