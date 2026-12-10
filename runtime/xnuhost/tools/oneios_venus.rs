// SPDX-License-Identifier: MIT
//! oneios-venus: the host half of the Venus IPC bridge. A dynamic binary (links libvirglrenderer_venus.a and
//! /system/lib64/libvulkan.so) that the static xnuhost spawns as `--serve` and talks to over two SOCK_SEQPACKET
//! socketpairs: one for requests (with SCM_RIGHTS fd passing), one for retired fences. The vkr_* FFI lives only
//! here, behind xnuhost's `venus-vkr` feature, so xnuhost itself stays static.
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};

const VKR_RENDERER_THREAD_SYNC: u32 = 1 << 0;
const VKR_RENDERER_ASYNC_FENCE_CB: u32 = 1 << 1;

/// virtio_gpu's DRM capset id for Venus (include/uapi/linux/virtio_gpu.h).
pub const VIRTGPU_DRM_CAPSET_VENUS: u32 = 4;

// The wire protocol: one request per SOCK_SEQPACKET message, one reply per message, integers little-endian.
// Requests start with a u32 opcode; replies with an i32 status (0 = ok, else an errno).
const OP_GET_CAPSET: u32 = 1;
const OP_CTX_CREATE: u32 = 2;
const OP_CTX_DESTROY: u32 = 3;
const OP_SUBMIT_CMD: u32 = 4;
const OP_SUBMIT_FENCE: u32 = 5;
const OP_CREATE_RES: u32 = 6;
const OP_IMPORT_RES: u32 = 7;
const OP_DESTROY_RES: u32 = 8;
const OP_SHUTDOWN: u32 = 9;

/// One message at most; a guest's command stream is far smaller.
const IPC_MAX: usize = 256 << 10;
/// CMSG_SPACE(sizeof(int)) on LP64, as an 8-byte-aligned buffer.
const CMSG_INTS: usize = 4;

#[repr(C)]
struct VkrRendererCallbacks {
    debug_logger: Option<extern "C" fn(u32, *const u8, *mut c_void)>,
    retire_fence: Option<extern "C" fn(u32, u32, u64)>,
}

/// struct virgl_resource_vulkan_info (external/virglrenderer/src/virgl_resource.h).
#[repr(C)]
struct VulkanInfo {
    device_uuid: [u8; 16],
    driver_uuid: [u8; 16],
    allocation_size: u64,
    memory_type_index: u32,
}

unsafe extern "C" {
    fn vkr_get_capset(capset: *mut c_void, flags: u32) -> usize;
    fn vkr_renderer_init(flags: u32, cbs: *const VkrRendererCallbacks) -> bool;
    fn vkr_renderer_fini();
    fn vkr_renderer_create_context(
        ctx_id: u32,
        ctx_flags: u32,
        nlen: u32,
        name: *const u8,
    ) -> bool;
    fn vkr_renderer_destroy_context(ctx_id: u32);
    fn vkr_renderer_submit_cmd(ctx_id: u32, cmd: *mut c_void, size: u32) -> bool;
    fn vkr_renderer_submit_fence(
        ctx_id: u32,
        flags: u32,
        ring_idx: u64,
        fence_id: u64,
    ) -> bool;
    fn vkr_renderer_create_resource(
        ctx_id: u32,
        res_id: u32,
        blob_id: u64,
        blob_size: u64,
        blob_flags: u32,
        out_fd_type: *mut i32,
        out_res_fd: *mut i32,
        out_map_info: *mut u32,
        out_vulkan_info: *mut VulkanInfo,
        out_map_ptr: *mut *mut c_void,
        out_fd_offset: *mut u64,
    ) -> bool;
    fn vkr_renderer_import_resource(
        ctx_id: u32,
        res_id: u32,
        fd_type: i32,
        fd: i32,
        size: u64,
    ) -> bool;
    fn vkr_renderer_destroy_resource(ctx_id: u32, res_id: u32);
}

extern "C" fn on_debug_log(level: u32, msg: *const u8, _user_data: *mut c_void) {
    if !msg.is_null() {
        let s = unsafe { std::ffi::CStr::from_ptr(msg.cast()) };
        eprintln!("oneios-venus[vkr {level}]: {}", s.to_string_lossy());
    }
}

static VKR_CBS: VkrRendererCallbacks = VkrRendererCallbacks {
    debug_logger: Some(on_debug_log),
    retire_fence: Some(on_retire_fence),
};

/// ONEIOS_VENUS_NOTIFY_FD, or -1: where a retired fence is written as 16 little-endian bytes.
static NOTIFY_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_retire_fence(ctx_id: u32, ring_idx: u32, fence_id: u64) {
    if ring_idx > 0 {
        eprintln!("oneios-venus: RETIRE_FENCE ctx={ctx_id} ring={ring_idx} fence={fence_id}");
    }
    let fd = NOTIFY_FD.load(Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    let mut p = [0u8; 16];
    p[0..4].copy_from_slice(&ctx_id.to_le_bytes());
    p[4..8].copy_from_slice(&ring_idx.to_le_bytes());
    p[8..16].copy_from_slice(&fence_id.to_le_bytes());
    unsafe {
        libc::write(fd, p.as_ptr() as *const c_void, p.len());
    }
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

/// One message, with the fd it carries (if any), from `fd`.
fn recv_msg(fd: i32) -> Result<(Vec<u8>, Option<i32>), String> {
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

/// One message to `fd`, optionally passing `pass` along in SCM_RIGHTS.
fn send_msg(fd: i32, buf: &[u8], pass: Option<i32>) -> Result<(), String> {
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

/// One request's reply, and the fd to pass back with it (owned by the caller once sent).
fn handle(op: u32, req: &[u8], fds: &[i32]) -> (Vec<u8>, Option<i32>) {
    let mut rep = Vec::with_capacity(64);
    let mut status: i32 = 0;
    let mut out_fd: Option<i32> = None;
    match op {
        OP_GET_CAPSET => {
            let flags = if req.len() >= 8 { u32_at(req, 4) } else { 0 };
            let size = unsafe { vkr_get_capset(std::ptr::null_mut(), flags) };
            let mut capset = vec![0u8; size];
            unsafe { vkr_get_capset(capset.as_mut_ptr() as *mut c_void, flags) };
            rep.extend_from_slice(&0i32.to_le_bytes());
            rep.extend_from_slice(&(size as u32).to_le_bytes());
            rep.extend_from_slice(&capset);
            return (rep, None);
        }
        OP_CTX_CREATE => {
            if req.len() < 16 {
                status = libc::EINVAL;
            } else {
                let (ctx, capset, nlen) = (u32_at(req, 4), u32_at(req, 8), u32_at(req, 12) as usize);
                if req.len() < 16 + nlen {
                    status = libc::EINVAL;
                } else {
                    let ok = unsafe {
                        vkr_renderer_create_context(ctx, capset, nlen as u32, req[16..].as_ptr())
                    };
                    status = if ok { 0 } else { libc::EIO };
                }
            }
        }
        OP_CTX_DESTROY => {
            if req.len() < 8 {
                status = libc::EINVAL;
            } else {
                unsafe { vkr_renderer_destroy_context(u32_at(req, 4)) };
            }
        }
        OP_SUBMIT_CMD => {
            if req.len() < 12 {
                status = libc::EINVAL;
            } else {
                let (ctx, size) = (u32_at(req, 4), u32_at(req, 8) as usize);
                if req.len() < 12 + size {
                    status = libc::EINVAL;
                } else {
                    let ok =
                        unsafe { vkr_renderer_submit_cmd(ctx, req[12..].as_ptr() as *mut c_void, size as u32) };
                    if !ok { eprintln!("oneios-venus: SUBMIT_CMD ctx={ctx} size={size} ok=false"); }
                    status = if ok { 0 } else { libc::EIO };
                }
            }
        }
        OP_SUBMIT_FENCE => {
            if req.len() < 28 {
                status = libc::EINVAL;
            } else {
                let ok = unsafe {
                    vkr_renderer_submit_fence(
                        u32_at(req, 4),
                        u32_at(req, 8),
                        u64_at(req, 12),
                        u64_at(req, 20),
                    )
                };
                eprintln!("oneios-venus: SUBMIT_FENCE ctx={} ring={} fence={} ok={ok}", u32_at(req, 4), u64_at(req, 12), u64_at(req, 20));
                status = if ok { 0 } else { libc::EIO };
            }
        }
        OP_CREATE_RES => {
            if req.len() < 32 {
                status = libc::EINVAL;
            } else {
                let mut fd_type: i32 = -1;
                let mut res_fd: i32 = -1;
                let mut map_info: u32 = 0;
                let mut vk = VulkanInfo {
                    device_uuid: [0; 16],
                    driver_uuid: [0; 16],
                    allocation_size: 0,
                    memory_type_index: 0,
                };
                let mut map_ptr: *mut c_void = std::ptr::null_mut();
                let mut fd_offset: u64 = 0;
                let ok = unsafe {
                    vkr_renderer_create_resource(
                        u32_at(req, 4),
                        u32_at(req, 8),
                        u64_at(req, 12),
                        u64_at(req, 20),
                        u32_at(req, 28),
                        &mut fd_type,
                        &mut res_fd,
                        &mut map_info,
                        &mut vk,
                        &mut map_ptr,
                        &mut fd_offset,
                    )
                };
                eprintln!("oneios-venus: CREATE_RES ctx={} res={} blob_id={} size={} ok={} fd_type={} fd={} map_info={}", u32_at(req, 4), u32_at(req, 8), u64_at(req, 12), u64_at(req, 20), ok, fd_type, res_fd, map_info);
                status = if ok { 0 } else { libc::EIO };
                if ok && res_fd >= 0 {
                    out_fd = Some(res_fd);
                }
                rep.extend_from_slice(&status.to_le_bytes());
                rep.extend_from_slice(&fd_type.to_le_bytes());
                rep.extend_from_slice(&map_info.to_le_bytes());
                rep.extend_from_slice(&fd_offset.to_le_bytes());
                rep.extend_from_slice(&vk.allocation_size.to_le_bytes());
                rep.extend_from_slice(&vk.memory_type_index.to_le_bytes());
                rep.extend_from_slice(&vk.device_uuid);
                rep.extend_from_slice(&vk.driver_uuid);
                return (rep, out_fd);
            }
        }
        OP_IMPORT_RES => {
            if req.len() < 24 || fds.is_empty() {
                status = libc::EINVAL;
            } else {
                let ok = unsafe {
                    vkr_renderer_import_resource(
                        u32_at(req, 4),
                        u32_at(req, 8),
                        i32::from_le_bytes(req[12..16].try_into().unwrap()),
                        fds[0],
                        u64_at(req, 16),
                    )
                };
                status = if ok { 0 } else { libc::EIO };
            }
        }
        OP_DESTROY_RES => {
            if req.len() < 12 {
                status = libc::EINVAL;
            } else {
                unsafe { vkr_renderer_destroy_resource(u32_at(req, 4), u32_at(req, 8)) };
            }
        }
        OP_SHUTDOWN => {}
        _ => status = libc::ENOSYS,
    }
    rep.extend_from_slice(&status.to_le_bytes());
    (rep, out_fd)
}

/// `--serve`: read ONEIOS_VENUS_CMD_FD / ONEIOS_VENUS_NOTIFY_FD and answer requests until Shutdown or EOF.
fn serve() -> Result<(), String> {
    let cmd_fd: i32 = std::env::var("ONEIOS_VENUS_CMD_FD")
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or("ONEIOS_VENUS_CMD_FD unset")?;
    let notify_fd: i32 = std::env::var("ONEIOS_VENUS_NOTIFY_FD")
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or("ONEIOS_VENUS_NOTIFY_FD unset")?;
    NOTIFY_FD.store(notify_fd, Ordering::Release);

    if std::env::var_os("ANDROID_EMU_VK_LOADER_PATH").is_none() {
        // SAFETY: single-threaded startup, before vkr_renderer_init spawns its threads.
        unsafe { std::env::set_var("ANDROID_EMU_VK_LOADER_PATH", "/system/lib64/libvulkan.so") };
    }

    if std::env::var_os("VENUS_POOL_HOST_VA").is_none() {
        if let (Some(fd), Some(off), Some(sz)) = (
            std::env::var("VENUS_POOL_FD").ok().and_then(|v| v.parse::<i32>().ok()),
            std::env::var("VENUS_POOL_FD_OFFSET").ok().and_then(|v| v.parse::<u64>().ok()),
            std::env::var("VENUS_POOL_SIZE").ok().and_then(|v| v.parse::<u64>().ok()),
        ) {
            if fd >= 0 && sz > 0 {
                let p = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        sz as usize,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        fd,
                        off as libc::off_t,
                    )
                };
                if p != libc::MAP_FAILED {
                    unsafe { std::env::set_var("VENUS_POOL_HOST_VA", format!("0x{:x}", p as usize)) };
                    eprintln!("oneios-venus: mapped VENUS_POOL_FD={fd} off=0x{off:x} size=0x{sz:x} at {p:p}");
                } else {
                    eprintln!("oneios-venus: mmap VENUS_POOL_FD failed: {}", std::io::Error::last_os_error());
                }
            }
        }
    }

    let flags = VKR_RENDERER_THREAD_SYNC | VKR_RENDERER_ASYNC_FENCE_CB;
    if !unsafe { vkr_renderer_init(flags, &VKR_CBS) } {
        return Err("vkr_renderer_init failed".into());
    }

    loop {
        let Ok((req, fds)) = recv_msg(cmd_fd) else { break };
        if req.len() < 4 {
            break;
        }
        let op = u32_at(&req, 0);
        let t0 = std::time::Instant::now();
        let (reply, out_fd) = handle(op, &req, fds.as_slice());
        let ms = t0.elapsed().as_millis();
        if ms >= 50 {
            let ctx = if req.len() >= 8 { u32_at(&req, 4) } else { 0 };
            eprintln!("oneios-venus: SLOW op={op} ctx={ctx} len={} elapsed={ms}ms", req.len());
        }
        let sent = send_msg(cmd_fd, &reply, out_fd).is_ok();
        if let Some(fd) = out_fd {
            unsafe { libc::close(fd) };
        }
        if !sent || op == OP_SHUTDOWN {
            break;
        }
    }
    unsafe { vkr_renderer_fini() };
    Ok(())
}

fn selftest_vkr() -> Result<(), String> {
    if std::env::var_os("ANDROID_EMU_VK_LOADER_PATH").is_none() {
        // SAFETY: single-threaded startup before vkr_renderer_init spawns threads.
        unsafe { std::env::set_var("ANDROID_EMU_VK_LOADER_PATH", "/system/lib64/libvulkan.so") };
    }

    unsafe {
        let capset_sz = vkr_get_capset(std::ptr::null_mut(), 0);
        if capset_sz < 16 {
            return Err(format!("vkr_get_capset returned unexpected size {capset_sz}"));
        }
        let mut capset = vec![0u8; capset_sz];
        vkr_get_capset(capset.as_mut_ptr() as *mut c_void, 0);
        let wire_ver = u32_at(&capset, 0);
        let vk_xml = u32_at(&capset, 4);
        let cmd_ser = u32_at(&capset, 8);
        let venus_proto = u32_at(&capset, 12);

        let flags = VKR_RENDERER_THREAD_SYNC | VKR_RENDERER_ASYNC_FENCE_CB;
        if !vkr_renderer_init(flags, &VKR_CBS) {
            return Err("vkr_renderer_init failed".into());
        }

        let name = b"vivo-v27-selftest";
        let ok = vkr_renderer_create_context(1, VIRTGPU_DRM_CAPSET_VENUS, name.len() as u32, name.as_ptr());
        if !ok {
            vkr_renderer_fini();
            return Err("vkr_renderer_create_context(1) failed".into());
        }

        vkr_renderer_destroy_context(1);
        vkr_renderer_fini();

        println!(
            "PASS: virglrenderer Venus (capset={capset_sz} bytes, wire={wire_ver}, vk_xml=0x{vk_xml:x}, cmd_ser={cmd_ser}, proto={venus_proto}, ctx create/destroy OK)"
        );
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--selftest") => {
            if let Err(e) = xnuhost::gpu3d_venus::selftest() {
                eprintln!("FAIL: {e}");
                std::process::exit(1);
            }
            if let Err(e) = selftest_vkr() {
                eprintln!("FAIL: {e}");
                std::process::exit(1);
            }
        }
        Some("--selftest-vkr") => {
            if let Err(e) = selftest_vkr() {
                eprintln!("FAIL: {e}");
                std::process::exit(1);
            }
        }
        Some("--serve") => {
            if let Err(e) = serve() {
                eprintln!("oneios-venus: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("usage: oneios-venus [--serve | --selftest | --selftest-vkr]");
            std::process::exit(2);
        }
    }
}