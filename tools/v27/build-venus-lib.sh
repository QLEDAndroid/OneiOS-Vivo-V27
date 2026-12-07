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

# Generate all vkr_*_gen.h headers into $OUT/gen in one shot
python3 "$V/src/venus/vkr_device_object.py" -o "$OUT/gen" "$V/src/venus/vkr_device_object.json"
ls -la "$OUT/gen"

# Standalone config.h for the Venus build path.  This intentionally does NOT
# include runtime/xnuhost/drm2kgsl/config.h (which enables ENABLE_DRM and the
# glibc-only HAVE_PTHREAD_SETAFFINITY that Android Bionic lacks).  Only the
# macros actually consumed by external/virglrenderer/src/** are defined here.
cat > "$OUT/config.h" <<'EOF'
#ifndef BUILD_VENUS_CONFIG_H
#define BUILD_VENUS_CONFIG_H
#pragma once

/* Venus feature toggles.  Sources check these via #ifdef, so the disabled
 * ones MUST be left undefined (defining them to 0 still enables the code). */
#define ENABLE_VENUS 1
#define VIRGL_RENDERER_UNSTABLE_APIS 1
#define ENABLE_VENUS_VALIDATE 0
#define ENABLE_RENDER_SERVER_WORKER_THREAD 1
#undef  ENABLE_DRM
#undef  ENABLE_MINIGBM_ALLOCATION
#undef  ENABLE_GBM_ALLOCATION
#undef  HAVE_PTHREAD_SETAFFINITY

/* Endianness -- u_endian.h hard-errors without these. */
#define UTIL_ARCH_LITTLE_ENDIAN 1
#define UTIL_ARCH_BIG_ENDIAN 0

/* HAVE_CONFIG_H so non-vkr sources (virgl_util.c) pick up this file. */
#define HAVE_CONFIG_H 1

/* Pthread / libc features available on Android Bionic (API >= 30). */
#define HAVE_PTHREAD 1
#define HAVE_PTHREAD_CONDATTR_SETCLOCK 1
#define HAVE_DLFCN_H 1
#define HAVE_SYS_UIO_H 1
#define HAVE_SYS_EVENTFD_H 1
#define HAVE_EVENTFD_H 1
#define HAVE_MEMFD_CREATE 1
#define HAVE_STRTOK_R 1
#define HAVE_TIMESPEC_GET 1

/* Compiler builtins & function attributes -- clang on NDK supports all. */
#define HAVE___BUILTIN_BSWAP32 1
#define HAVE___BUILTIN_BSWAP64 1
#define HAVE___BUILTIN_CLZ 1
#define HAVE___BUILTIN_CLZLL 1
#define HAVE___BUILTIN_EXPECT 1
#define HAVE___BUILTIN_FFS 1
#define HAVE___BUILTIN_FFSLL 1
#define HAVE___BUILTIN_POPCOUNT 1
#define HAVE___BUILTIN_POPCOUNTLL 1
#define HAVE___BUILTIN_TYPES_COMPATIBLE_P 1
#define HAVE___BUILTIN_UNREACHABLE 1
#define HAVE_FUNC_ATTRIBUTE_CONST 1
#define HAVE_FUNC_ATTRIBUTE_FLATTEN 1
#define HAVE_FUNC_ATTRIBUTE_FORMAT 1
#define HAVE_FUNC_ATTRIBUTE_MALLOC 1
#define HAVE_FUNC_ATTRIBUTE_NORETURN 1
#define HAVE_FUNC_ATTRIBUTE_PACKED 1
#define HAVE_FUNC_ATTRIBUTE_PURE 1
#define HAVE_FUNC_ATTRIBUTE_RETURNS_NONNULL 1
#define HAVE_FUNC_ATTRIBUTE_UNUSED 1
#define HAVE_FUNC_ATTRIBUTE_WARN_UNUSED_RESULT 1
#define HAVE_FUNC_ATTRIBUTE_WEAK 1

#endif /* BUILD_VENUS_CONFIG_H */
EOF

CFLAGS=(
  -O2 -fPIC -std=gnu11 -D_GNU_SOURCE -DHAVE_CONFIG_H -include "$OUT/config.h"
  -Wno-unused-parameter -Wno-missing-field-initializers -Wno-sign-compare -Wno-deprecated-declarations
  -I"$OUT"
  -I"$OUT/gen"
  -I"$V/src" -I"$V/src/venus" -I"$V/src/venus/venus-protocol"
  -I"$V/src/drm" -I"$V/src/drm/drm-uapi"
  -I"$V/src/mesa" -I"$V/src/mesa/util" -I"$V/src/mesa/compat" -I"$V/src/mesa/pipe"
  -I"$V/src/gallium/include" -I"$V/src/gallium/auxiliary" -I"$V/src/gallium/auxiliary/util"
  -I/usr/include/libdrm
)

cat > "$OUT/os_misc_android.c" <<'EOF'
#include <stdio.h>
#include <stdlib.h>
void os_log_message(const char *message) {
  if (message) { fputs(message, stderr); fflush(stderr); }
}
const char *os_get_option(const char *name) {
  return name ? getenv(name) : NULL;
}
EOF

SRCS=(
  "$OUT/os_misc_android.c"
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
