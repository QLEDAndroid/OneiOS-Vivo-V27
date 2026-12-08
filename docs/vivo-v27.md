# Vivo V27 5G (V2231) — iOS 27.0.1 (24A446) Port Status

- **Device:** Vivo V27 5G (`V2231`), Dimensity 7200 (`MT6886`), ARM Mali-G610 MC4, `7422 MiB` RAM, `39-bit` user VA, locked bootloader + `ReSukiSU` temporary root.
- **Constraints:** Everything stays under `/data/local/tmp/oneios/`; never stop `surfaceflinger` (`--display shm`); all builds run on GitHub Actions (`QLEDAndroid/OneiOS-Vivo-V27`).

## Completed
- **Host Venus IPC & Metal Addon:** `oneios-venus --serve` + `NativeAdrenoMetal.bundle` (`arm64e`, `libvulkan_freedreno.dylib`, `H9ISP.mediacapture`) packed in `vivo-v27-combined.gpuaddon` (`7,069,328` B, 3 CDHashes trusted).
- **iOS 27.0.1 (`24A446`) Booted to SpringBoard:** Fixed `newfs_apfs` `EBADARCH` (`86`) via explicit `boot-args=` (no iOS 16 legacy flags) and bypassed `"Unable to Activate"` via `identity-production-fuses=0`.
- **Verified Working:** Lock screen, Home Screen, Control Center, Messages, Camera UI, Wi-Fi (`192.168.1.17`), Audio, Haptics, Touch (`8-9 ms`), and `oneios-display` (`120 Hz`). `jetsam` kills: `0`.

## Active Fix & Next Steps
1. **GPU `map_blob` fix (`runtime/xnuhost/src/gpu3d_venus.rs`):** `CMD_RESOURCE_MAP_BLOB` (`0x208`) failed with `0x1205` (`e00002ca`) because `map_blob` returned `pool_pa + off` (`> 4 GB`) instead of pool-relative `off`, forcing CPU fallback (`85 flushes with no GPU work`). Fixed to return `off` / `b.off`.
2. **After rebuild:** Push `xnuhost` to `/data/local/tmp/oneios/runtime/bin/`, switch to `ram=3584M` + `ram-ondemand=1` + safe `am kill-all` in `run-ios27.sh`, and re-test Mali-G610 3D Metal + Camera preview (`H9ISP.mediacapture`).
3. **Stage C:** `3.5-4 GB` RAM tuning, Dynamic Island + `Vivo V27 5G` / selectable iPhone model ID, Vivo FlashCharge wattage bridge, shared Android/iOS storage, and toggleable rootless Jailbreak (`jb=0/1`) + Manager APK.