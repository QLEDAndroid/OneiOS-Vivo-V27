use std::ffi::c_void;

const VKR_RENDERER_THREAD_SYNC: u32 = 1 << 0;
const VKR_RENDERER_ASYNC_FENCE_CB: u32 = 1 << 1;

#[repr(C)]
struct VkrRendererCallbacks {
    debug_logger: Option<extern "C" fn(u32, *const u8, *mut c_void)>,
    retire_fence: Option<extern "C" fn(u32, u32, u64)>,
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
}

extern "C" fn on_retire_fence(ctx_id: u32, ring_idx: u32, fence_id: u64) {
    eprintln!("vkr: retire_fence ctx={ctx_id} ring={ring_idx} fence={fence_id}");
}

static VKR_CBS: VkrRendererCallbacks = VkrRendererCallbacks {
    debug_logger: None,
    retire_fence: Some(on_retire_fence),
};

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
        let wire_ver = u32::from_le_bytes(capset[0..4].try_into().unwrap());
        let vk_xml = u32::from_le_bytes(capset[4..8].try_into().unwrap());
        let cmd_ser = u32::from_le_bytes(capset[8..12].try_into().unwrap());
        let venus_proto = u32::from_le_bytes(capset[12..16].try_into().unwrap());

        let flags = VKR_RENDERER_THREAD_SYNC | VKR_RENDERER_ASYNC_FENCE_CB;
        if !vkr_renderer_init(flags, &VKR_CBS) {
            return Err("vkr_renderer_init failed".into());
        }

        let name = b"vivo-v27-selftest";
        let ok = vkr_renderer_create_context(1, 0, name.len() as u32, name.as_ptr());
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
        _ => {
            eprintln!("usage: oneios-venus [--selftest | --selftest-vkr]");
            std::process::exit(2);
        }
    }
}