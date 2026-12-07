#!/usr/bin/env bash
set -euo pipefail

TC="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin"
CC="$TC/aarch64-linux-android30-clang"
AR="$TC/llvm-ar"
V="external/virglrenderer"
OUT="build-venus"

mkdir -p "$OUT/obj" "$OUT/gen" stage-v27/lib

# Header-only libdrm (for drm_fourcc.h)
if [ ! -f /usr/include/libdrm/drm_fourcc.h ]; then
  sudo apt-get update -qq && sudo apt-get install -y -qq libdrm-dev > /dev/null
fi

# Generate all vkr_*_gen.h headers using virglrenderer's own vkr_device_object.py
python3 - <<'PY'
import os, re, subprocess, glob

v = "external/virglrenderer"
gen_dir = "build-venus/gen"
py_script = os.path.join(v, "src/venus/vkr_device_object.py")

# Find all #include "vkr_*_gen.h" across src/venus
needed = set()
for path in glob.glob(os.path.join(v, "src/venus/*.[ch]")):
    with open(path, "r", errors="replace") as f:
        for m in re.finditer(r'#include\s+"(vkr_([a-z0-9_]+)_gen\.h)"', f.read()):
            needed.add((m.group(1), m.group(2)))

# Read vkr_device_object.py to detect CLI style (-o vs stdout)
with open(py_script, "r", errors="replace") as f:
    py_src = f.read()

print("Generating headers:", sorted(x[0] for x in needed))
for hdr, obj in sorted(needed):
    out_path = os.path.join(gen_dir, hdr)
    if "-o" in py_src or "--output" in py_src:
        subprocess.check_call(["python3", py_script, "-o", out_path, obj])
    else:
        data = subprocess.check_output(["python3", py_script, obj])
        with open(out_path, "wb") as out_f:
            out_f.write(data)
PY

cat > "$OUT/venus_config.h" <<'EOF'
#pragma once
#include "config.h"
#define ENABLE_VENUS 1
#define ENABLE_VENUS_VALIDATE 0
#define ENABLE_RENDER_SERVER_WORKER_THREAD 1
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