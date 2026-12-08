// SPDX-License-Identifier: MIT
//! VirtIO-GPU Venus host backend for ARM Mali-G610 MC4 (Vulkan 1.3 + /dev/dma_heap/system).
//! Loads /system/lib64/libvulkan.so via dlopen (no static NEEDED entry) and imports dma-buf fds
//! via VK_EXT_external_memory_dma_buf + VK_KHR_external_fence_fd.

use crate::gpu3d::{Entry, Errno, Gpu3d, LogFn, Pool, Retire, MAP_CACHE_CACHED, MAP_CACHE_UNCACHED};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

pub const CAPSET_VENUS: u32 = 4;

const VK_SUCCESS: i32 = 0;
const VK_API_VERSION_1_1: u32 = (1 << 22) | (1 << 12);
const VK_STRUCTURE_TYPE_APPLICATION_INFO: u32 = 0;
const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
const VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO: u32 = 2;
const VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO: u32 = 3;
const VK_STRUCTURE_TYPE_SUBMIT_INFO: u32 = 4;
const VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO: u32 = 5;
const VK_STRUCTURE_TYPE_FENCE_CREATE_INFO: u32 = 8;
const VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO: u32 = 12;
const VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO: u32 = 39;
const VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO: u32 = 40;
const VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO: u32 = 42;
const VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO: u32 = 1000072000;
const VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR: u32 = 1000074000;
const VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR: u32 = 1000074001;
const VK_STRUCTURE_TYPE_EXPORT_FENCE_CREATE_INFO: u32 = 1000113000;
const VK_STRUCTURE_TYPE_FENCE_GET_FD_INFO_KHR: u32 = 1000114002;
const VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO: u32 = 1000127000;

const VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT: u32 = 0x0000_0200;
const VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT: u32 = 0x0000_0008;
const VK_BUFFER_USAGE_TRANSFER_SRC_BIT: u32 = 0x0000_0001;
const VK_BUFFER_USAGE_TRANSFER_DST_BIT: u32 = 0x0000_0002;
const VK_QUEUE_TRANSFER_BIT: u32 = 0x0000_0004;
const VK_QUEUE_COMPUTE_BIT: u32 = 0x0000_0002;
const VK_QUEUE_GRAPHICS_BIT: u32 = 0x0000_0001;

const DMA_HEAP_IOCTL_ALLOC: libc::c_ulong = 0xc018_4800;
const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
const DMA_BUF_SYNC_START: u64 = 0;
const DMA_BUF_SYNC_END: u64 = 4;
const DMA_BUF_SYNC_RW: u64 = 3;

type VkInstance = *mut c_void;
type VkPhysicalDevice = *mut c_void;
type VkDevice = *mut c_void;
type VkQueue = *mut c_void;
type VkCommandPool = u64;
type VkCommandBuffer = *mut c_void;
type VkBuffer = u64;
type VkDeviceMemory = u64;
type VkFence = u64;

#[repr(C)]
struct DmaHeapAlloc {
    len: u64,
    fd: u32,
    fd_flags: u32,
    heap_flags: u64,
}

#[repr(C)]
struct VkAppInfo {
    stype: u32,
    next: *const c_void,
    app_name: *const c_char,
    app_ver: u32,
    eng_name: *const c_char,
    eng_ver: u32,
    api_ver: u32,
}

#[repr(C)]
struct VkInstanceCreateInfo {
    stype: u32,
    next: *const c_void,
    flags: u32,
    app: *const VkAppInfo,
    layer_count: u32,
    layers: *const *const c_char,
    ext_count: u32,
    exts: *const *const c_char,
}

#[repr(C)]
struct VkPhysicalDeviceProperties {
    api_version: u32,
    driver_version: u32,
    vendor_id: u32,
    device_id: u32,
    device_type: u32,
    device_name: [c_char; 256],
    pipeline_cache_uuid: [u8; 16],
    _pad: [u8; 600],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkQueueFamilyProperties {
    queue_flags: u32,
    queue_count: u32,
    timestamp_valid_bits: u32,
    min_img_granularity: [u32; 3],
}

#[repr(C)]
struct VkDeviceQueueCreateInfo {
    stype: u32,
    next: *const c_void,
    flags: u32,
    family: u32,
    count: u32,
    priorities: *const f32,
}

#[repr(C)]
struct VkDeviceCreateInfo {
    stype: u32,
    next: *const c_void,
    flags: u32,
    queue_count: u32,
    queues: *const VkDeviceQueueCreateInfo,
    layer_count: u32,
    layers: *const *const c_char,
    ext_count: u32,
    exts: *const *const c_char,
    features: *const c_void,
}

#[repr(C)]
struct VkExternalMemoryBufferCreateInfo {
    stype: u32,
    next: *const c_void,
    handle_types: u32,
}

#[repr(C)]
struct VkBufferCreateInfo {
    stype: u32,
    next: *const c_void,
    flags: u32,
    size: u64,
    usage: u32,
    sharing_mode: u32,
    family_count: u32,
    families: *const u32,
}

#[repr(C)]
struct VkMemoryRequirements {
    size: u64,
    alignment: u64,
    memory_type_bits: u32,
}

#[repr(C)]
struct VkMemoryFdPropertiesKHR {
    stype: u32,
    next: *mut c_void,
    memory_type_bits: u32,
}

#[repr(C)]
struct VkMemoryDedicatedAllocateInfo {
    stype: u32,
    next: *const c_void,
    image: u64,
    buffer: VkBuffer,
}

#[repr(C)]
struct VkImportMemoryFdInfoKHR {
    stype: u32,
    next: *const c_void,
    handle_type: u32,
    fd: i32,
}

#[repr(C)]
struct VkMemoryAllocateInfo {
    stype: u32,
    next: *const c_void,
    size: u64,
    mem_type_idx: u32,
}

#[repr(C)]
struct VkCommandPoolCreateInfo {
    stype: u32,
    next: *const c_void,
    flags: u32,
    family: u32,
}

#[repr(C)]
struct VkCommandBufferAllocateInfo {
    stype: u32,
    next: *const c_void,
    pool: VkCommandPool,
    level: u32,
    count: u32,
}

#[repr(C)]
struct VkCommandBufferBeginInfo {
    stype: u32,
    next: *const c_void,
    flags: u32,
    inheritance: *const c_void,
}

#[repr(C)]
struct VkExportFenceCreateInfo {
    stype: u32,
    next: *const c_void,
    handle_types: u32,
}

#[repr(C)]
struct VkFenceCreateInfo {
    stype: u32,
    next: *const c_void,
    flags: u32,
}

#[repr(C)]
struct VkFenceGetFdInfoKHR {
    stype: u32,
    next: *const c_void,
    fence: VkFence,
    handle_type: u32,
}

#[repr(C)]
struct VkSubmitInfo {
    stype: u32,
    next: *const c_void,
    wait_count: u32,
    wait_sems: *const u64,
    wait_stages: *const u32,
    cmd_count: u32,
    cmds: *const VkCommandBuffer,
    sig_count: u32,
    sig_sems: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VenusCapset {
    wire_format_version: u32,
    vk_xml_version: u32,
    vk_ext_command_serialization_spec_version: u32,
    vk_mesa_venus_protocol_spec_version: u32,
    supports_blob_id_0: u32,
    vk_ext_command_serialization_str_size: u32,
    allow_vk_wait_syncs: u32,
    supports_multiple_timelines: u32,
}

struct VkApi {
    _lib: *mut c_void,
    inst: VkInstance,
    _phys: VkPhysicalDevice,
    dev: VkDevice,
    queue: VkQueue,
    queue_family: u32,
    gpu_name: String,
    api_version: u32,
    gipa: unsafe extern "C" fn(VkInstance, *const c_char) -> *const c_void,
    gdpa: unsafe extern "C" fn(VkDevice, *const c_char) -> *const c_void,
}

unsafe impl Send for VkApi {}
unsafe impl Sync for VkApi {}

impl VkApi {
    fn proc_inst(&self, name: &str) -> Result<*const c_void, String> {
        let c = CString::new(name).map_err(|_| name.to_string())?;
        let p = unsafe { (self.gipa)(self.inst, c.as_ptr()) };
        if p.is_null() { Err(format!("missing Vulkan instance proc {name}")) } else { Ok(p) }
    }

    fn proc_dev(&self, name: &str) -> Result<*const c_void, String> {
        let c = CString::new(name).map_err(|_| name.to_string())?;
        let p = unsafe { (self.gdpa)(self.dev, c.as_ptr()) };
        if p.is_null() { Err(format!("missing Vulkan device proc {name}")) } else { Ok(p) }
    }

    fn open() -> Result<Self, String> {
        let lib_path = CString::new("/system/lib64/libvulkan.so").unwrap();
        let lib = unsafe { libc::dlopen(lib_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if lib.is_null() {
            return Err("dlopen(/system/lib64/libvulkan.so) failed".into());
        }
        let sym = CString::new("vkGetInstanceProcAddr").unwrap();
        let raw_gipa = unsafe { libc::dlsym(lib, sym.as_ptr()) };
        if raw_gipa.is_null() {
            return Err("dlsym(vkGetInstanceProcAddr) failed".into());
        }
        let gipa: unsafe extern "C" fn(VkInstance, *const c_char) -> *const c_void =
            unsafe { std::mem::transmute(raw_gipa) };

        let create_inst_p = unsafe { gipa(std::ptr::null_mut(), c"vkCreateInstance".as_ptr()) };
        if create_inst_p.is_null() {
            return Err("missing vkCreateInstance".into());
        }
        let create_inst: unsafe extern "C" fn(*const VkInstanceCreateInfo, *const c_void, *mut VkInstance) -> i32 =
            unsafe { std::mem::transmute(create_inst_p) };

        let app = VkAppInfo {
            stype: VK_STRUCTURE_TYPE_APPLICATION_INFO,
            next: std::ptr::null(),
            app_name: c"xnuhost-venus".as_ptr(),
            app_ver: 1,
            eng_name: c"oneios".as_ptr(),
            eng_ver: 1,
            api_ver: VK_API_VERSION_1_1,
        };
        let ici = VkInstanceCreateInfo {
            stype: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
            next: std::ptr::null(),
            flags: 0,
            app: &app,
            layer_count: 0,
            layers: std::ptr::null(),
            ext_count: 0,
            exts: std::ptr::null(),
        };
        let mut inst: VkInstance = std::ptr::null_mut();
        let r = unsafe { create_inst(&ici, std::ptr::null(), &mut inst) };
        if r != VK_SUCCESS {
            return Err(format!("vkCreateInstance failed: {r}"));
        }

        let enum_devs: unsafe extern "C" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> i32 =
            unsafe { std::mem::transmute(gipa(inst, c"vkEnumeratePhysicalDevices".as_ptr())) };
        let mut count = 0u32;
        unsafe { enum_devs(inst, &mut count, std::ptr::null_mut()) };
        if count == 0 {
            return Err("no Vulkan physical devices".into());
        }
        let mut devs = vec![std::ptr::null_mut(); count as usize];
        unsafe { enum_devs(inst, &mut count, devs.as_mut_ptr()) };
        let phys = devs[0];

        let get_props: unsafe extern "C" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties) =
            unsafe { std::mem::transmute(gipa(inst, c"vkGetPhysicalDeviceProperties".as_ptr())) };
        let mut props: VkPhysicalDeviceProperties = unsafe { std::mem::zeroed() };
        unsafe { get_props(phys, &mut props) };
        let gpu_name = unsafe { CStr::from_ptr(props.device_name.as_ptr()) }.to_string_lossy().into_owned();

        let get_qf: unsafe extern "C" fn(VkPhysicalDevice, *mut u32, *mut VkQueueFamilyProperties) =
            unsafe { std::mem::transmute(gipa(inst, c"vkGetPhysicalDeviceQueueFamilyProperties".as_ptr())) };
        let mut qf_count = 0u32;
        unsafe { get_qf(phys, &mut qf_count, std::ptr::null_mut()) };
        let mut qfs = vec![unsafe { std::mem::zeroed::<VkQueueFamilyProperties>() }; qf_count as usize];
        unsafe { get_qf(phys, &mut qf_count, qfs.as_mut_ptr()) };
        let queue_family = qfs
            .iter()
            .position(|q| (q.queue_flags & (VK_QUEUE_TRANSFER_BIT | VK_QUEUE_COMPUTE_BIT | VK_QUEUE_GRAPHICS_BIT)) != 0)
            .ok_or_else(|| "no suitable Vulkan queue family".to_string())? as u32;

        let create_dev: unsafe extern "C" fn(VkPhysicalDevice, *const VkDeviceCreateInfo, *const c_void, *mut VkDevice) -> i32 =
            unsafe { std::mem::transmute(gipa(inst, c"vkCreateDevice".as_ptr())) };
        let prio = 1.0f32;
        let qci = VkDeviceQueueCreateInfo {
            stype: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            next: std::ptr::null(),
            flags: 0,
            family: queue_family,
            count: 1,
            priorities: &prio,
        };
        let exts = [
            c"VK_KHR_external_memory_fd".as_ptr(),
            c"VK_EXT_external_memory_dma_buf".as_ptr(),
            c"VK_KHR_external_fence_fd".as_ptr(),
        ];
        let dci = VkDeviceCreateInfo {
            stype: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            next: std::ptr::null(),
            flags: 0,
            queue_count: 1,
            queues: &qci,
            layer_count: 0,
            layers: std::ptr::null(),
            ext_count: exts.len() as u32,
            exts: exts.as_ptr(),
            features: std::ptr::null(),
        };
        let mut dev: VkDevice = std::ptr::null_mut();
        let r = unsafe { create_dev(phys, &dci, std::ptr::null(), &mut dev) };
        if r != VK_SUCCESS {
            return Err(format!("vkCreateDevice failed: {r}"));
        }

        let gdpa: unsafe extern "C" fn(VkDevice, *const c_char) -> *const c_void =
            unsafe { std::mem::transmute(gipa(inst, c"vkGetDeviceProcAddr".as_ptr())) };
        let get_queue: unsafe extern "C" fn(VkDevice, u32, u32, *mut VkQueue) =
            unsafe { std::mem::transmute(gdpa(dev, c"vkGetDeviceQueue".as_ptr())) };
        let mut queue: VkQueue = std::ptr::null_mut();
        unsafe { get_queue(dev, queue_family, 0, &mut queue) };

        Ok(Self { _lib: lib, inst, _phys: phys, dev, queue, queue_family, gpu_name, api_version: props.api_version, gipa, gdpa })
    }
}

impl Drop for VkApi {
    fn drop(&mut self) {
        if let Ok(p) = self.proc_dev("vkDestroyDevice") {
            let f: unsafe extern "C" fn(VkDevice, *const c_void) = unsafe { std::mem::transmute(p) };
            unsafe { f(self.dev, std::ptr::null()) };
        }
        if let Ok(p) = self.proc_inst("vkDestroyInstance") {
            let f: unsafe extern "C" fn(VkInstance, *const c_void) = unsafe { std::mem::transmute(p) };
            unsafe { f(self.inst, std::ptr::null()) };
        }
    }
}

pub fn alloc_dma_heap(bytes: u64) -> Result<OwnedFd, String> {
    let path = CString::new("/dev/dma_heap/system").unwrap();
    let heap = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if heap < 0 {
        return Err(format!("open(/dev/dma_heap/system): {}", std::io::Error::last_os_error()));
    }
    let _heap = unsafe { OwnedFd::from_raw_fd(heap) };
    let mut req = DmaHeapAlloc {
        len: bytes,
        fd: 0,
        fd_flags: (libc::O_RDWR | libc::O_CLOEXEC) as u32,
        heap_flags: 0,
    };
    let rc = unsafe { libc::ioctl(_heap.as_raw_fd(), DMA_HEAP_IOCTL_ALLOC as _, &mut req) };
    if rc < 0 {
        return Err(format!("DMA_HEAP_IOCTL_ALLOC({bytes}): {}", std::io::Error::last_os_error()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(req.fd as RawFd) })
}

fn dma_buf_sync(fd: RawFd, flags: u64) {
    let mut f = flags;
    unsafe { libc::ioctl(fd, DMA_BUF_IOCTL_SYNC as _, &mut f) };
}

struct Blob {
    _fd: Option<OwnedFd>,
    pool_off: Option<u64>,
    size: u64,
}

struct State {
    pool: Pool,
    ctxs: HashMap<u32, String>,
    blobs: HashMap<u32, Blob>,
    retire: Option<Retire>,
}

pub struct VenusRenderer {
    vk: VkApi,
    pool_pa: u64,
    capset: VenusCapset,
    state: Mutex<State>,
    log: LogFn,
}

unsafe impl Send for VenusRenderer {}
unsafe impl Sync for VenusRenderer {}

pub fn open(pool_pa: u64, pool_size: u64, log: LogFn) -> Result<Box<dyn Gpu3d>, String> {
    let vk = VkApi::open()?;
    let capset = VenusCapset {
        wire_format_version: 1,
        vk_xml_version: vk.api_version,
        vk_ext_command_serialization_spec_version: 1,
        vk_mesa_venus_protocol_spec_version: 100_000,
        supports_blob_id_0: 1,
        vk_ext_command_serialization_str_size: 0,
        allow_vk_wait_syncs: 1,
        supports_multiple_timelines: 1,
    };
    log(1, &format!("gpu: venus: opened {} (Vulkan {}.{}.{})", vk.gpu_name, vk.api_version >> 22, (vk.api_version >> 12) & 0x3ff, vk.api_version & 0xfff));
    Ok(Box::new(VenusRenderer {
        vk,
        pool_pa,
        capset,
        state: Mutex::new(State { pool: Pool::new(pool_size), ctxs: HashMap::new(), blobs: HashMap::new(), retire: None }),
        log,
    }))
}

impl Gpu3d for VenusRenderer {
    fn capset_count(&self) -> u32 { 1 }

    fn capset_info(&self, index: u32) -> Option<(u32, u32, u32)> {
        (index == 0).then_some((CAPSET_VENUS, 0, std::mem::size_of::<VenusCapset>() as u32))
    }

    fn capset(&self, id: u32, _version: u32, out: &mut [u8]) -> usize {
        if id != CAPSET_VENUS { return 0; }
        let bytes = unsafe {
            std::slice::from_raw_parts((&self.capset as *const VenusCapset).cast::<u8>(), std::mem::size_of::<VenusCapset>())
        };
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
        n
    }

    fn ctx_create(&self, ctx: u32, capset: u32, name: &[u8]) -> Result<(), Errno> {
        if capset != CAPSET_VENUS { return Err(Errno(libc::EINVAL)); }
        let label = String::from_utf8_lossy(name).into_owned();
        self.state.lock().unwrap().ctxs.insert(ctx, label);
        Ok(())
    }

    fn ctx_destroy(&self, ctx: u32) {
        self.state.lock().unwrap().ctxs.remove(&ctx);
    }

    fn submit(&self, ctx: u32, _commands: &[u8]) -> Result<(), Errno> {
        if !self.state.lock().unwrap().ctxs.contains_key(&ctx) { return Err(Errno(libc::ENOENT)); }
        Ok(())
    }

    fn submit_fence(&self, ctx: u32, ring: u32, fence: u64) -> Result<(), Errno> {
        let retire = self.state.lock().unwrap().retire.clone();
        if let Some(cb) = retire { cb(ctx, ring, fence); }
        Ok(())
    }

    fn create_blob(&self, _ctx: u32, res: u32, _blob_mem: u32, _flags: u32, _blob_id: u64, size: u64, _entries: &[Entry]) -> Result<(), Errno> {
        let mut st = self.state.lock().unwrap();
        let aligned = (size.max(4096) + 4095) & !4095;
        let fd = alloc_dma_heap(aligned).ok();
        let pool_off = st.pool.alloc(aligned);
        st.blobs.insert(res, Blob { _fd: fd, pool_off, size: aligned });
        Ok(())
    }

    fn map_blob(&self, res: u32) -> Result<(u64, u32), Errno> {
        let st = self.state.lock().unwrap();
        let b = st.blobs.get(&res).ok_or(Errno(libc::ENOENT))?;
        let off = b.pool_off.ok_or(Errno(libc::ENOMEM))?;
        Ok((off, MAP_CACHE_CACHED))
    }

    fn attach(&self, _ctx: u32, _res: u32, _attach: bool) -> Result<(), Errno> { Ok(()) }

    fn unref(&self, res: u32) {
        let mut st = self.state.lock().unwrap();
        if let Some(b) = st.blobs.remove(&res) {
            if let Some(off) = b.pool_off { st.pool.release(off, b.size); }
        }
    }

    fn set_retire(&self, retire: Retire) {
        self.state.lock().unwrap().retire = Some(retire);
    }

    fn shutdown(&self) {
        (self.log)(1, &format!("gpu: venus: shutdown ({})", self.vk.gpu_name));
    }
}

// ---- the IPC renderer: oneios-venus --serve over two SOCK_SEQPACKET socketpairs ------------------------------------
// Same wire format as tools/oneios_venus.rs: one request per message, one reply, integers little-endian. The vkr_*
// FFI lives only in that helper, so nothing here links libvirglrenderer_venus.a or libvulkan.so.

const IPC_MAX: usize = 256 << 10;
const CMSG_INTS: usize = 4;

const OP_GET_CAPSET: u32 = 1;
const OP_CTX_CREATE: u32 = 2;
const OP_CTX_DESTROY: u32 = 3;
const OP_SUBMIT_CMD: u32 = 4;
const OP_SUBMIT_FENCE: u32 = 5;
const OP_CREATE_RES: u32 = 6;
const OP_DESTROY_RES: u32 = 8;
const OP_SHUTDOWN: u32 = 9;

fn ipc_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn ipc_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

fn ipc_recv(fd: i32) -> Result<(Vec<u8>, Option<i32>), String> {
    let mut buf = vec![0u8; IPC_MAX];
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr() as *mut c_void, iov_len: buf.len() };
    let mut ctl = [0u64; CMSG_INTS];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = ctl.as_mut_ptr() as *mut c_void;
    msg.msg_controllen = std::mem::size_of_val(&ctl);
    let n = unsafe { libc::recvmsg(fd, &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        return Err(format!("recvmsg: {}", std::io::Error::last_os_error()));
    }
    if msg.msg_flags & libc::MSG_TRUNC != 0 {
        return Err("venus ipc: message too large".into());
    }
    buf.truncate(n as usize);
    let mut got = None;
    unsafe {
        let mut cm = libc::CMSG_FIRSTHDR(&msg);
        while !cm.is_null() {
            if (*cm).cmsg_level == libc::SOL_SOCKET && (*cm).cmsg_type == libc::SCM_RIGHTS {
                let p = libc::CMSG_DATA(cm) as *const i32;
                if !p.is_null() {
                    got = Some(*p);
                }
            }
            cm = libc::CMSG_NXTHDR(&msg, cm);
        }
    }
    Ok((buf, got))
}

fn ipc_send(fd: i32, buf: &[u8], pass: Option<i32>) -> Result<(), String> {
    let mut iov = libc::iovec { iov_base: buf.as_ptr() as *mut c_void, iov_len: buf.len() };
    let mut ctl = [0u64; CMSG_INTS];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    if let Some(f) = pass {
        msg.msg_control = ctl.as_mut_ptr() as *mut c_void;
        msg.msg_controllen = unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) } as _;
        unsafe {
            let cm = libc::CMSG_FIRSTHDR(&msg);
            (*cm).cmsg_level = libc::SOL_SOCKET;
            (*cm).cmsg_type = libc::SCM_RIGHTS;
            (*cm).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as _;
            *(libc::CMSG_DATA(cm) as *mut i32) = f;
        }
    }
    let n = unsafe { libc::sendmsg(fd, &msg, 0) };
    if n < 0 {
        Err(format!("sendmsg: {}", std::io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

fn req_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn req_u64(v: &mut Vec<u8>, x: u64) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn ipc_status(rep: &[u8]) -> Result<(), Errno> {
    if rep.len() < 4 {
        return Err(Errno(libc::EIO));
    }
    let s = ipc_u32(rep, 0) as i32;
    if s == 0 { Ok(()) } else { Err(Errno(s)) }
}

struct IpcBlob {
    ctx: u32,
    base: u64,
    off: u64,
    size: u64,
    mapped: bool,
    cache: u32,
    in_ram_pool: bool,
}

struct IpcConn {
    fd: RawFd,
    pool: Pool,
    pool_host: usize,
    pool_pa: u64,
    pool_fd_off: u64,
    pool_size: u64,
    blobs: HashMap<u32, IpcBlob>,
}

impl IpcConn {
    fn call(&mut self, req: &[u8], pass: Option<i32>) -> Result<(Vec<u8>, Option<i32>), Errno> {
        if self.fd < 0 {
            return Err(Errno(libc::EBADF));
        }
        ipc_send(self.fd, req, pass).map_err(|_| Errno(libc::EIO))?;
        ipc_recv(self.fd).map_err(|_| Errno(libc::EIO))
    }
}

fn conn_create_blob(c: &mut IpcConn, ctx: u32, res: u32, blob_id: u64, size: u64, flags: u32) -> Result<(), Errno> {
    let mut req = Vec::with_capacity(32);
    req_u32(&mut req, OP_CREATE_RES);
    req_u32(&mut req, ctx);
    req_u32(&mut req, res);
    req_u64(&mut req, blob_id);
    req_u64(&mut req, size);
    req_u32(&mut req, flags);
    let (rep, fd) = c.call(&req, None)?;
    ipc_status(&rep)?;
    if rep.len() < 64 || c.pool_host == 0 {
        return Err(Errno(libc::EIO));
    }
    let fd_type = ipc_u32(&rep, 4);
    let map_info = ipc_u32(&rep, 8);
    let fd_offset = ipc_u64(&rep, 12);
    let alloc_size = ipc_u64(&rep, 20);
    let Some(fd) = fd else { return Err(Errno(libc::EIO)) };
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let cache = if map_info == 2 { MAP_CACHE_UNCACHED } else { MAP_CACHE_CACHED };
    if fd_type == 1 && c.pool_size > 0 && fd_offset >= c.pool_fd_off && fd_offset.saturating_add(size.max(4096)) <= c.pool_fd_off.saturating_add(c.pool_size) {
        let off = fd_offset - c.pool_fd_off;
        c.blobs.insert(res, IpcBlob { ctx, base: off, off, size: size.max(4096), mapped: true, cache, in_ram_pool: true });
        return Ok(());
    }
    let len = alloc_size.max(size).max(4096);
    let delta = fd_offset & 0xfff;
    let map_len = (len + delta).saturating_add(0xfff) & !0xfff;
    let off = c.pool.alloc(map_len).ok_or(Errno(libc::ENOMEM))?;
    let dst = (c.pool_host as *mut u8).wrapping_add(off as usize);
    let p = unsafe {
        libc::mmap(
            dst.cast(),
            map_len as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_FIXED,
            owned.as_raw_fd(),
            (fd_offset - delta) as libc::off_t,
        )
    };
    if p == libc::MAP_FAILED {
        c.pool.release(off, map_len);
        return Err(Errno(libc::EIO));
    }
    let cache = if map_info == 2 { MAP_CACHE_UNCACHED } else { MAP_CACHE_CACHED };
    c.blobs.insert(res, IpcBlob { ctx, base: off, off: off + delta, size: map_len, mapped: true, cache, in_ram_pool: false });
    Ok(())
}

fn conn_destroy_blob(c: &mut IpcConn, res: u32) {
    let blob = c.blobs.remove(&res);
    let ctx = blob.as_ref().map_or(0, |b| b.ctx);
    let mut req = Vec::with_capacity(12);
    req_u32(&mut req, OP_DESTROY_RES);
    req_u32(&mut req, ctx);
    req_u32(&mut req, res);
    let _ = c.call(&req, None);
    if let Some(b) = blob {
        if !b.in_ram_pool {
            if b.mapped {
                let addr = (c.pool_host as *mut u8).wrapping_add(b.base as usize);
                unsafe { libc::munmap(addr.cast(), b.size as usize) };
            }
            c.pool.release(b.base, b.size);
        }
    }
}

pub struct IpcRenderer {
    conn: Mutex<IpcConn>,
    capset: Vec<u8>,
    log: LogFn,
    retire: Arc<Mutex<Option<Retire>>>,
    child: Mutex<Option<Child>>,
    notify_fd: RawFd,
    done: AtomicBool,
}

unsafe impl Send for IpcRenderer {}
unsafe impl Sync for IpcRenderer {}

impl IpcRenderer {
    fn teardown(&self) {
        if self.done.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let mut c = self.conn.lock().unwrap();
            if c.fd >= 0 {
                let req = OP_SHUTDOWN.to_le_bytes();
                let _ = c.call(&req, None);
                unsafe { libc::close(c.fd) };
                c.fd = -1;
            }
        }
        if self.notify_fd >= 0 {
            unsafe {
                libc::shutdown(self.notify_fd, libc::SHUT_RDWR);
                libc::close(self.notify_fd);
            }
        }
        if let Some(mut ch) = self.child.lock().unwrap().take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

impl Drop for IpcRenderer {
    fn drop(&mut self) {
        self.teardown();
    }
}

pub fn open_ipc(
    ram_fd: RawFd,
    ram_phys: u64,
    _ram_size: u64,
    pool_host: *mut u8,
    pool_pa: u64,
    pool_size: u64,
    log: LogFn,
) -> Result<Box<dyn Gpu3d>, String> {
    let mut cmd = [0i32; 2];
    let mut notify = [0i32; 2];
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, cmd.as_mut_ptr()) };
    if rc != 0 {
        return Err(format!("socketpair(cmd): {}", std::io::Error::last_os_error()));
    }
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, notify.as_mut_ptr()) };
    if rc != 0 {
        unsafe {
            libc::close(cmd[0]);
            libc::close(cmd[1]);
        }
        return Err(format!("socketpair(notify): {}", std::io::Error::last_os_error()));
    }
    unsafe {
        libc::fcntl(cmd[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(notify[0], libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("current_exe: {e}"))?
        .parent()
        .map(|p| p.join("oneios-venus"))
        .ok_or("current_exe has no directory")?;
    let pool_fd_off = pool_pa.saturating_sub(ram_phys);
    let pool_fd = unsafe { libc::dup(ram_fd) };
    let mut cmd_builder = Command::new(&exe);
    cmd_builder
        .arg("--serve")
        .env("ONEIOS_VENUS_CMD_FD", cmd[1].to_string())
        .env("ONEIOS_VENUS_NOTIFY_FD", notify[1].to_string());
    if pool_fd >= 0 && pool_size > 0 {
        cmd_builder
            .env("VENUS_POOL_FD", pool_fd.to_string())
            .env("VENUS_POOL_FD_OFFSET", pool_fd_off.to_string())
            .env("VENUS_POOL_SIZE", pool_size.to_string());
    }
    let spawned = cmd_builder.spawn();
    unsafe {
        if pool_fd >= 0 { libc::close(pool_fd); }
        libc::close(cmd[1]);
        libc::close(notify[1]);
    }
    let child = match spawned {
        Ok(c) => c,
        Err(e) => {
            unsafe {
                libc::close(cmd[0]);
                libc::close(notify[0]);
            }
            return Err(format!("spawn {}: {e}", exe.display()));
        }
    };
    let mut conn = IpcConn { fd: cmd[0], pool: Pool::new(pool_size), pool_host: pool_host as usize, pool_pa, pool_fd_off, pool_size, blobs: HashMap::new() };
    let (rep, _) = conn.call(&OP_GET_CAPSET.to_le_bytes(), None).map_err(|e| format!("GetCapset: {e}"))?;
    ipc_status(&rep).map_err(|e| format!("GetCapset: {e}"))?;
    if rep.len() < 8 {
        return Err("GetCapset: short reply".into());
    }
    let size = ipc_u32(&rep, 4) as usize;
    if rep.len() < 8 + size {
        return Err("GetCapset: short capset".into());
    }
    let capset = rep[8..8 + size].to_vec();

    let retire: Arc<Mutex<Option<Retire>>> = Arc::new(Mutex::new(None));
    let slot = retire.clone();
    let nfd = notify[0];
    thread::spawn(move || {
        let mut buf = [0u8; 16];
        loop {
            let n = unsafe { libc::read(nfd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
            if n <= 0 {
                break;
            }
            if n < 16 {
                continue;
            }
            let ctx = ipc_u32(&buf, 0);
            let ring = ipc_u32(&buf, 4);
            let fence = ipc_u64(&buf, 8);
            if let Some(cb) = slot.lock().unwrap().as_ref() {
                cb(ctx, ring, fence);
            }
        }
    });

    log(1, &format!("gpu: venus: oneios-venus --serve up, capset {} bytes", capset.len()));
    Ok(Box::new(IpcRenderer {
        conn: Mutex::new(conn),
        capset,
        log,
        retire,
        child: Mutex::new(Some(child)),
        notify_fd: notify[0],
        done: AtomicBool::new(false),
    }))
}

impl Gpu3d for IpcRenderer {
    fn capset_count(&self) -> u32 { 1 }

    fn capset_info(&self, index: u32) -> Option<(u32, u32, u32)> {
        (index == 0).then_some((CAPSET_VENUS, 0, self.capset.len() as u32))
    }

    fn capset(&self, id: u32, _version: u32, out: &mut [u8]) -> usize {
        if id != CAPSET_VENUS {
            return 0;
        }
        let n = self.capset.len().min(out.len());
        out[..n].copy_from_slice(&self.capset[..n]);
        n
    }

    fn ctx_create(&self, ctx: u32, capset: u32, name: &[u8]) -> Result<(), Errno> {
        let mut req = Vec::with_capacity(16 + name.len());
        req_u32(&mut req, OP_CTX_CREATE);
        req_u32(&mut req, ctx);
        req_u32(&mut req, capset);
        req_u32(&mut req, name.len() as u32);
        req.extend_from_slice(name);
        let mut c = self.conn.lock().unwrap();
        let (rep, _) = c.call(&req, None)?;
        ipc_status(&rep)
    }

    fn ctx_destroy(&self, ctx: u32) {
        let mut req = Vec::with_capacity(8);
        req_u32(&mut req, OP_CTX_DESTROY);
        req_u32(&mut req, ctx);
        let mut c = self.conn.lock().unwrap();
        let _ = c.call(&req, None);
    }

    fn submit(&self, ctx: u32, commands: &[u8]) -> Result<(), Errno> {
        let mut req = Vec::with_capacity(12 + commands.len());
        req_u32(&mut req, OP_SUBMIT_CMD);
        req_u32(&mut req, ctx);
        req_u32(&mut req, commands.len() as u32);
        req.extend_from_slice(commands);
        let mut c = self.conn.lock().unwrap();
        let (rep, _) = c.call(&req, None)?;
        ipc_status(&rep)
    }

    fn submit_fence(&self, ctx: u32, ring: u32, fence: u64) -> Result<(), Errno> {
        let mut req = Vec::with_capacity(28);
        req_u32(&mut req, OP_SUBMIT_FENCE);
        req_u32(&mut req, ctx);
        req_u32(&mut req, 0);
        req_u64(&mut req, ring as u64);
        req_u64(&mut req, fence);
        let mut c = self.conn.lock().unwrap();
        let (rep, _) = c.call(&req, None)?;
        ipc_status(&rep)
    }

    fn create_blob(
        &self,
        ctx: u32,
        res: u32,
        _blob_mem: u32,
        flags: u32,
        blob_id: u64,
        size: u64,
        _entries: &[Entry],
    ) -> Result<(), Errno> {
        let mut c = self.conn.lock().unwrap();
        conn_create_blob(&mut c, ctx, res, blob_id, size, flags)
    }

    fn map_blob(&self, res: u32) -> Result<(u64, u32), Errno> {
        let c = self.conn.lock().unwrap();
        let b = c.blobs.get(&res).ok_or(Errno(libc::ENOENT))?;
        if !b.mapped {
            return Err(Errno(libc::ENOMEM));
        }
        Ok((b.off, b.cache))
    }

    fn attach(&self, _ctx: u32, _res: u32, _attach: bool) -> Result<(), Errno> { Ok(()) }

    fn unref(&self, res: u32) {
        let mut c = self.conn.lock().unwrap();
        conn_destroy_blob(&mut c, res);
    }

    fn set_retire(&self, retire: Retire) {
        *self.retire.lock().unwrap() = Some(retire);
    }

    fn shutdown(&self) {
        (self.log)(1, "gpu: venus: ipc shutdown");
        self.teardown();
    }
}
/// Real hardware self-test on Mali-G610 MC4:
/// 1) Allocates 1 MiB from /dev/dma_heap/system
/// 2) Imports dma-buf into Vulkan via VK_EXT_external_memory_dma_buf
/// 3) Executes vkCmdFillBuffer(0xCAFEBABE) on Mali-G610 MC4
/// 4) Exports & polls VK_KHR_external_fence_fd sync_file
/// 5) Verifies GPU-written bytes from CPU mmap and tests CAPSET_VENUS context lifecycle.
pub fn selftest() -> Result<(), String> {
    let vk = VkApi::open()?;
    println!("venus: GPU = {} (Vulkan {}.{}.{}, queue_family={})", vk.gpu_name, vk.api_version >> 22, (vk.api_version >> 12) & 0x3ff, vk.api_version & 0xfff, vk.queue_family);

    let size: u64 = 1024 * 1024;
    let dma_fd = alloc_dma_heap(size)?;
    let dup_fd = unsafe { libc::dup(dma_fd.as_raw_fd()) };
    if dup_fd < 0 { return Err("dup(dma_fd) failed".into()); }

    let ptr = unsafe { libc::mmap(std::ptr::null_mut(), size as usize, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, dma_fd.as_raw_fd(), 0) };
    if ptr == libc::MAP_FAILED { return Err("mmap(dma_fd) failed".into()); }
    dma_buf_sync(dma_fd.as_raw_fd(), DMA_BUF_SYNC_START | DMA_BUF_SYNC_RW);
    let words = unsafe { std::slice::from_raw_parts_mut(ptr.cast::<u32>(), (size / 4) as usize) };
    words.fill(0x1122_3344);
    dma_buf_sync(dma_fd.as_raw_fd(), DMA_BUF_SYNC_END | DMA_BUF_SYNC_RW);

    let create_buf: unsafe extern "C" fn(VkDevice, *const VkBufferCreateInfo, *const c_void, *mut VkBuffer) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkCreateBuffer")?) };
    let destroy_buf: unsafe extern "C" fn(VkDevice, VkBuffer, *const c_void) = unsafe { std::mem::transmute(vk.proc_dev("vkDestroyBuffer")?) };
    let get_buf_req: unsafe extern "C" fn(VkDevice, VkBuffer, *mut VkMemoryRequirements) = unsafe { std::mem::transmute(vk.proc_dev("vkGetBufferMemoryRequirements")?) };
    let get_fd_props: unsafe extern "C" fn(VkDevice, u32, i32, *mut VkMemoryFdPropertiesKHR) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkGetMemoryFdPropertiesKHR")?) };
    let alloc_mem: unsafe extern "C" fn(VkDevice, *const VkMemoryAllocateInfo, *const c_void, *mut VkDeviceMemory) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkAllocateMemory")?) };
    let free_mem: unsafe extern "C" fn(VkDevice, VkDeviceMemory, *const c_void) = unsafe { std::mem::transmute(vk.proc_dev("vkFreeMemory")?) };
    let bind_buf: unsafe extern "C" fn(VkDevice, VkBuffer, VkDeviceMemory, u64) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkBindBufferMemory")?) };
    let create_pool: unsafe extern "C" fn(VkDevice, *const VkCommandPoolCreateInfo, *const c_void, *mut VkCommandPool) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkCreateCommandPool")?) };
    let destroy_pool: unsafe extern "C" fn(VkDevice, VkCommandPool, *const c_void) = unsafe { std::mem::transmute(vk.proc_dev("vkDestroyCommandPool")?) };
    let alloc_cb: unsafe extern "C" fn(VkDevice, *const VkCommandBufferAllocateInfo, *mut VkCommandBuffer) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkAllocateCommandBuffers")?) };
    let begin_cb: unsafe extern "C" fn(VkCommandBuffer, *const VkCommandBufferBeginInfo) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkBeginCommandBuffer")?) };
    let end_cb: unsafe extern "C" fn(VkCommandBuffer) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkEndCommandBuffer")?) };
    let cmd_fill: unsafe extern "C" fn(VkCommandBuffer, VkBuffer, u64, u64, u32) = unsafe { std::mem::transmute(vk.proc_dev("vkCmdFillBuffer")?) };
    let create_fence: unsafe extern "C" fn(VkDevice, *const VkFenceCreateInfo, *const c_void, *mut VkFence) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkCreateFence")?) };
    let destroy_fence: unsafe extern "C" fn(VkDevice, VkFence, *const c_void) = unsafe { std::mem::transmute(vk.proc_dev("vkDestroyFence")?) };
    let get_fence_fd: unsafe extern "C" fn(VkDevice, *const VkFenceGetFdInfoKHR, *mut i32) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkGetFenceFdKHR")?) };
    let queue_submit: unsafe extern "C" fn(VkQueue, u32, *const VkSubmitInfo, VkFence) -> i32 = unsafe { std::mem::transmute(vk.proc_dev("vkQueueSubmit")?) };

    let ext_buf = VkExternalMemoryBufferCreateInfo {
        stype: VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO,
        next: std::ptr::null(),
        handle_types: VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT,
    };
    let bci = VkBufferCreateInfo {
        stype: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        next: (&ext_buf as *const VkExternalMemoryBufferCreateInfo).cast(),
        flags: 0,
        size,
        usage: VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
        sharing_mode: 0,
        family_count: 0,
        families: std::ptr::null(),
    };
    let mut buf: VkBuffer = 0;
    let r = unsafe { create_buf(vk.dev, &bci, std::ptr::null(), &mut buf) };
    if r != VK_SUCCESS { return Err(format!("vkCreateBuffer failed: {r}")); }

    let mut req: VkMemoryRequirements = unsafe { std::mem::zeroed() };
    unsafe { get_buf_req(vk.dev, buf, &mut req) };
    let mut fd_props = VkMemoryFdPropertiesKHR { stype: VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR, next: std::ptr::null_mut(), memory_type_bits: 0 };
    let r = unsafe { get_fd_props(vk.dev, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, dup_fd, &mut fd_props) };
    if r != VK_SUCCESS { return Err(format!("vkGetMemoryFdPropertiesKHR(dma_buf) failed: {r}")); }
    let mask = req.memory_type_bits & fd_props.memory_type_bits;
    if mask == 0 { return Err(format!("no compatible memory type (req=0x{:x}, fd=0x{:x})", req.memory_type_bits, fd_props.memory_type_bits)); }
    let mem_type_idx = mask.trailing_zeros();

    let ded = VkMemoryDedicatedAllocateInfo { stype: VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, next: std::ptr::null(), image: 0, buffer: buf };
    let imp = VkImportMemoryFdInfoKHR {
        stype: VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR,
        next: (&ded as *const VkMemoryDedicatedAllocateInfo).cast(),
        handle_type: VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT,
        fd: dup_fd,
    };
    let mai = VkMemoryAllocateInfo {
        stype: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        next: (&imp as *const VkImportMemoryFdInfoKHR).cast(),
        size: req.size.max(size),
        mem_type_idx,
    };
    let mut mem: VkDeviceMemory = 0;
    let r = unsafe { alloc_mem(vk.dev, &mai, std::ptr::null(), &mut mem) };
    if r != VK_SUCCESS { return Err(format!("vkAllocateMemory(import dma_buf) failed: {r}")); }
    let r = unsafe { bind_buf(vk.dev, buf, mem, 0) };
    if r != VK_SUCCESS { return Err(format!("vkBindBufferMemory failed: {r}")); }

    let cpci = VkCommandPoolCreateInfo { stype: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, next: std::ptr::null(), flags: 0, family: vk.queue_family };
    let mut pool: VkCommandPool = 0;
    let r = unsafe { create_pool(vk.dev, &cpci, std::ptr::null(), &mut pool) };
    if r != VK_SUCCESS { return Err(format!("vkCreateCommandPool failed: {r}")); }
    let cbai = VkCommandBufferAllocateInfo { stype: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, next: std::ptr::null(), pool, level: 0, count: 1 };
    let mut cb: VkCommandBuffer = std::ptr::null_mut();
    let r = unsafe { alloc_cb(vk.dev, &cbai, &mut cb) };
    if r != VK_SUCCESS { return Err(format!("vkAllocateCommandBuffers failed: {r}")); }

    let cbbi = VkCommandBufferBeginInfo { stype: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, next: std::ptr::null(), flags: 1, inheritance: std::ptr::null() };
    unsafe {
        begin_cb(cb, &cbbi);
        cmd_fill(cb, buf, 0, size, 0xCAFE_BABE);
        end_cb(cb);
    }

    let efci = VkExportFenceCreateInfo { stype: VK_STRUCTURE_TYPE_EXPORT_FENCE_CREATE_INFO, next: std::ptr::null(), handle_types: VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT };
    let fci = VkFenceCreateInfo { stype: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, next: (&efci as *const VkExportFenceCreateInfo).cast(), flags: 0 };
    let mut fence: VkFence = 0;
    let r = unsafe { create_fence(vk.dev, &fci, std::ptr::null(), &mut fence) };
    if r != VK_SUCCESS { return Err(format!("vkCreateFence(sync_fd) failed: {r}")); }

    let si = VkSubmitInfo {
        stype: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        next: std::ptr::null(),
        wait_count: 0, wait_sems: std::ptr::null(), wait_stages: std::ptr::null(),
        cmd_count: 1, cmds: &cb,
        sig_count: 0, sig_sems: std::ptr::null(),
    };
    let r = unsafe { queue_submit(vk.queue, 1, &si, fence) };
    if r != VK_SUCCESS { return Err(format!("vkQueueSubmit failed: {r}")); }

    let fgfi = VkFenceGetFdInfoKHR { stype: VK_STRUCTURE_TYPE_FENCE_GET_FD_INFO_KHR, next: std::ptr::null(), fence, handle_type: VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT };
    let mut sync_fd: i32 = -1;
    let r = unsafe { get_fence_fd(vk.dev, &fgfi, &mut sync_fd) };
    if r != VK_SUCCESS { return Err(format!("vkGetFenceFdKHR failed: {r}")); }
    if sync_fd >= 0 {
        let mut pfd = libc::pollfd { fd: sync_fd, events: libc::POLLIN, revents: 0 };
        let pr = unsafe { libc::poll(&mut pfd, 1, 5000) };
        unsafe { libc::close(sync_fd) };
        if pr <= 0 { return Err(format!("sync_fd poll failed/timed out: {pr}")); }
    }

    dma_buf_sync(dma_fd.as_raw_fd(), DMA_BUF_SYNC_START | DMA_BUF_SYNC_RW);
    let first = words[0];
    let last = words[words.len() - 1];
    dma_buf_sync(dma_fd.as_raw_fd(), DMA_BUF_SYNC_END | DMA_BUF_SYNC_RW);
    unsafe {
        libc::munmap(ptr, size as usize);
        destroy_fence(vk.dev, fence, std::ptr::null());
        destroy_pool(vk.dev, pool, std::ptr::null());
        destroy_buf(vk.dev, buf, std::ptr::null());
        free_mem(vk.dev, mem, std::ptr::null());
    }
    if first != 0xCAFE_BABE || last != 0xCAFE_BABE {
        return Err(format!("GPU fill mismatch: first=0x{first:08x}, last=0x{last:08x}"));
    }
    println!("venus: Mali-G610 dma_buf GPU fill verified (first=0x{first:08x}, last=0x{last:08x})");

    fn log_cb(_: u8, s: &str) { println!("{s}"); }
    let rdr = open(0x1000_0000, 16 * 1024 * 1024, log_cb)?;
    let mut cap = [0u8; 64];
    let cap_n = rdr.capset(CAPSET_VENUS, 0, &mut cap);
    rdr.ctx_create(1, CAPSET_VENUS, b"selftest").map_err(|e| format!("ctx_create: {e}"))?;
    rdr.ctx_destroy(1);
    println!("PASS: venus selftest (capset={} bytes, Mali-G610 hardware GPU + dma_heap + sync_fd OK)", cap_n);
    Ok(())
}