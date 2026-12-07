#!/usr/bin/env bash
set -euo pipefail

TC="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin"
CC="$TC/aarch64-linux-android30-clang"
AR="$TC/llvm-ar"
V="external/virglrenderer"
OUT="build-venus"

mkdir -p "$OUT/obj" "$OUT/gen" stage-v27/lib

if [ ! -f /usr/include/libdrm/drm_fourcc.h ]; then
  sudo apt-get update -qq && sudo apt-get install -y -qq libdrm-dev > /dev/null
fi

# Generate all vkr_*_gen.h headers from src/venus/vkr_*.json
for j in "$V"/src/venus/vkr_*.json; do
  [ -f "$j" ] || continue
  hdr="$OUT/gen/$(basename "$j" .json)_gen.h"
  echo "GEN $hdr <- $j"
  python3 "$V/src/venus/vkr_device_object.py" -o "$hdr" "$j"
done

cat > "$OUT/venus_config.h" <<'EOF'
#pragma once
#include "config.h"
#define ENABLE_VENUS 1
#define ENABLE_VENUS_VALIDATE 0
#define ENABLE_RENDER_SERVER_WORKER_THREAD 1
#define ENABLE_MINIGBM_ALLOCATION 0
#define ENABLE_GBM_ALLOCATION 0
#define ENABLE_DRM 0
#ifndef HAVE_PTHREAD_SETAFFINITY
#define HAVE_PTHREAD_SETAFFINITY 0
#endif
EOF

CFLAGS=(
  -O2 -fPIC -std=gnu11 -D_GNU_SOURCE
  -Wno-unused-parameter -Wno-missing-field-initializers -Wno-sign-compare -Wno-deprecated-declarations
  -imacros "$OUT/venus_config.h"
  -I"$OUT/gen"
  -Iruntime/xnuhost/drm2kgsl
  -I"$V/src" -I"$V/src/venus" -I"$V/src/venus/venus-protocol"
  -I"$V/src/mesa" -I"$V/src/mesa/util" -I"$V/src/mesa/compat" -I"$V/src/mesa/pipe"
  -I"$V/src/gallium/include" -I"$V/src/gallium/auxiliary" -I"$V/src/gallium/auxiliary/util"
  -I/usr/include/libdrm
)

SRCS=(
  "$V"/src/venus/vkr_*.c
  "$V/src/virgl_context.c"
  "$V/src/virgl_resource.c"
  "$V/src/virgl_util.c"
  "$V/src/gallium/auxiliary/util/u_hash_table.c"
  "$V/src/mesa/util/hash_table.c"
  "$V/src/mesa/util/ralloc.c"
  "$V/src/mesa/util/os_file.c"
  "$V/src/mesa/util/anon_file.c"
  "$V/src/mesa/util/u_debug.c"
  "$V/src/mesa/util/u_math.c"
  "$V/src/mesa/util/u_cpu_detect.c"
)

for f in "${SRCS[@]}"; do
  [ -f "$f" ] || continue
  o="$OUT/obj/$(basename "$f" .c).o"
  echo "CC $f"
  "$CC" "${CFLAGS[@]}" -c "$f" -o "$o"
done

"$AR" rcs stage-v27/lib/libvirglrenderer_venus.a "$OUT"/obj/*.o
ls -lh stage-v27/lib/libvirglrenderer_venus.a
"$TC/llvm-nm" --defined-only stage-v27/lib/libvirglrenderer_venus.a | grep -E "vkr_renderer|vkr_context_create|vkr_ring" | head -n 25