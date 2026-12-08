# Vivo V27 5G (`V2231`) — iOS 27.0.1 (`24A446`) Porting Context & Handoff

**Last updated:** 2026-12-08 23:31 WIB (`UTC+7`)  
**Repository:** `QLEDAndroid/OneiOS-Vivo-V27` (`C:\Users\Habibul\Downloads\OneiOS-Vivo-V27`)  
**Target Device:** Vivo V27 5G (`V2231`), MediaTek Dimensity 7200 (`MT6886`), ARM Mali-G610 MC4, `7422 MiB` RAM (`~6143 MiB` zram), `39-bit` user VA, locked bootloader with temporary root (`ReSukiSU`).

---

## 1. Hard Constraints & Workflow Rules
- **Zero flash writes / zero bootloader unlock / zero data loss:** Everything on-device stays inside `/data/local/tmp/oneios/` and `/data/local/tmp/staging/`. Never stop `surfaceflinger` (`--display shm` + `oneios-display` over live `surfaceflinger`).
- **Low-end Windows laptop:** Never install Rust, Android NDK, LLVM, or Docker locally. All builds run on **GitHub Actions** (`ubuntu-latest` / `macos-15-intel`). Keep `C:` clean; use `D:` only for temporary transfers.
- **PowerShell & ADB rules:**
  - Always use `& 'C:\adb\adb.exe'`.
  - Write `.sh` scripts locally with `[Text.UTF8Encoding]::new($false)` (UTF-8 no-BOM, LF `\n` via `-replace "`r`n", "`n"`), `adb push` to `/data/local/tmp/staging/`, and run via `su -c "sh ..."`.
  - In PowerShell, resolve paths with `(Resolve-Path ...).Path` before calling `[IO.File]::ReadAllText` / `WriteAllText`.
- **Two-tab workflow:** **Tab A** = execute commands; **Tab B** = live `tail -F /data/local/tmp/oneios/logs/xnuhost.log`.

---

## 2. Completed & Verified Milestones

### Stage B — Mali-G610 Venus IPC, Metal Addon & Runtime
- **B1 & B2 (Complete):** Host `virglrenderer` Venus IPC (`oneios-venus --serve` + `xnuhost --gpu venus`) verified live (`Mali-G610 via oneios-venus`, capset 160 bytes).
- **B3.2a & B3.2b (Complete):** Built via `.github/workflows/build-v27-metal.yml`:
  - `NativeAdrenoMetal` (`14,766,800` B, `arm64e`, `minos 27.0`, SHA-1 `17d1b3464999b158dba6393d327f5d97b4ea8366`).
  - `libvulkan_freedreno.dylib` (`1,394,384` B, `arm64e`, `minos 26.0`, SHA-1 `ad727deb2e0913be019fe8d07249b1ce1abdee9c`, Mesa Venus).
  - `H9ISP.mediacapture` (SHA-1 `ed8930c878f9832b07f3489f2de86294f124d20a`).
  - Staged as `vivo-v27-combined.gpuaddon` (`7,069,328` B, 3 CDHashes trusted).

### iOS 27.0.1 (`24A446`, `iPhone18,2`) Boot & Fixes
- **Booted to SpringBoard (CPU/2D fallback):**
  - Fixed `newfs_apfs` `EBADARCH` (`86`) via explicit `boot-args=` in `config/xnuhost-ios27.conf`.
  - Bypassed `"Unable to Activate"` via `identity-production-fuses=0`.
  - Verified Lock Screen, Home Screen, Control Center, Messages, Camera UI, Wi-Fi (`192.168.1.17`), Audio, Haptics, Touch (`8–9 ms`), and `oneios-display` (`120 Hz`).
- **RAM Upgrade (Complete):** `run-ios27.sh` updated to `--ram 3584M` + `ram-ondemand=1` + `am kill-all` (`jetsam available ~1409 MiB`, `0` kills).
- **`gpu3d_venus.rs` `map_blob` Fix (Built, Deployed & Verified):**
  - Fixed `runtime/xnuhost/src/gpu3d_venus.rs` lines `551` and `977` to return pool-relative `off` / `b.off` instead of `pool_pa + off`.
  - Confirmed `virtio-gpu: command 208 response 1205 status e00002ca` is completely gone.
- **`oneios-venus` Tracing (Built, Deployed & Verified):**
  - Enabled `debug_logger` + `CREATE_RES` / `SUBMIT_CMD` tracing in `runtime/xnuhost/tools/oneios_venus.rs`.

---

## 3. Current Active Blocker (Handed Off to Codex)

### `backboardd` Aborts in Mesa Venus `vn_CreateInstance` (`expired ring alive status`)
- **Verified live trace from `xnuhost.log`:**
  - `AGXAccelerator type 0x4149 -> 0, AGXDeviceUserClient` succeeds for `backboardd`.
  - `oneios-venus: CREATE_RES ctx=1 res=3 blob_id=0 size=131072 ok=true fd_type=1 fd=6 map_info=1`
  - `oneios-venus: CREATE_RES ctx=1 res=4 blob_id=0 size=8192 ok=true fd_type=1 fd=6 map_info=1`
  - `oneios-venus: SUBMIT_CMD ctx=1 size=160 ok=true`
  - `virglrenderer` (`vkr_log`) emits **0 errors**.
  - ~8 s later, `backboardd` aborts (`SIGABRT`) inside `libvulkan_freedreno.dylib`:
    - `0x32b10` (`vn_CreateInstance`) → `0x1c830` (`stuck in %s wait with iter at %d`) → `0xb6b14` (`aborting on expired ring alive status at iter %d`).
  - After 3 `backboardd` crashes, `launchd` invokes `devicerecoverytool` and shuts down (`exit 4`).
- **Suspects under audit by Codex:**
  1. `gpu3d_venus.rs` `mmap(MAP_SHARED | MAP_FIXED)` over `pool_host` inside `m.fd` KVM memory slot vs `mem.rs` / `board.rs` (`KVM_SET_USER_MEMORY_REGION`, `VENUS_POOL_FD`).
  2. `0024-gpu-pool.patch` / `OneiOSAdreno.cpp` guest cacheability vs host `MAP_SHARED` memfd on ARM64.
  3. `tools/v27/vn_renderer_darwin.c`, `oneios_venus.rs`, and `virglrenderer/src/venus/vkr_ring.c` (`VK_RING_STATUS_ALIVE_BIT_MESA` / ring notify mismatch).

---

## 4. Stage C Roadmap (After Venus Ring & Camera Preview Are Verified)
1. **Camera preview (`H9ISP.mediacapture`):** Re-verify once Metal/CoreAnimation is live.
2. **Dynamic Island & Device Identity:** `Vivo V27 5G` / selectable iPhone model ID (`identity-*`, `artwork-subtype`, `corner-radius`).
3. **Vivo FlashCharge wattage bridge:** Expose real charging wattage/status to `ONEIOS BATTERY`.
4. **Shared Android ↔ iOS storage:** Safe shared folder bridge.
5. **Toggleable rootless Jailbreak (`jb=0/1`) + 1-tap Vivo V27 Manager APK.**