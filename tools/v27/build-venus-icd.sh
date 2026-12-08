#!/usr/bin/env bash
set -euo pipefail

ROOT="$(pwd)"
OUT="$ROOT/out/v27-venus"
MESA_SRC="$OUT/mesa"
MESA_BUILD="$OUT/build-ios"

rm -rf "$OUT"
mkdir -p "$OUT"

# Clone pinned mesa-droidvm into $MESA_SRC
git clone --local --no-hardlinks "$ROOT/external/mesa-droidvm" "$MESA_SRC"

# Apply OneiOS Darwin Mesa build patch
git -C "$MESA_SRC" apply "$ROOT/userland/metal-amd/patches/mesa/0001-oneios-darwin-build.patch"

# Drop in Darwin Venus IOKit renderer
cp "$ROOT/tools/v27/vn_renderer_darwin.c" "$MESA_SRC/src/virtio/vulkan/vn_renderer_darwin.c"

# Wire vn_renderer_darwin.c into src/virtio/vulkan/meson.build and vn_renderer.h
python3 - "$MESA_SRC" <<'PY'
import sys, pathlib
root = pathlib.Path(sys.argv[1])

mb = root / "src/virtio/vulkan/meson.build"
s = mb.read_text()
hook = """if host_machine.system() == 'darwin'
  libvn_files += files('vn_renderer_darwin.c')
  vn_deps += dependency('appleframeworks', modules : ['IOKit', 'CoreFoundation'])
endif

if not with_platform_windows"""
assert "if not with_platform_windows" in s
s = s.replace("if not with_platform_windows", hook, 1)
# Avoid vtest on darwin (needs unix sockets/vtest protocol we don't use)
s = s.replace("if not with_platform_windows\n  libvn_files += files('vn_renderer_vtest.c')",
              "if not with_platform_windows and host_machine.system() != 'darwin'\n  libvn_files += files('vn_renderer_vtest.c')")
mb.write_text(s)

vh = root / "src/virtio/vulkan/vn_renderer.h"
h = vh.read_text()
decl = """#ifdef __APPLE__
VkResult
vn_renderer_create_darwin(struct vn_instance *instance,
                          const VkAllocationCallbacks *alloc,
                          struct vn_renderer **renderer);
#endif

static inline VkResult
vn_renderer_create("""
assert "static inline VkResult\nvn_renderer_create(" in h
h = h.replace("static inline VkResult\nvn_renderer_create(", decl, 1)
body = """vn_renderer_create(struct vn_instance *instance,
                   const VkAllocationCallbacks *alloc,
                   struct vn_renderer **renderer)
{
#ifdef __APPLE__
   return vn_renderer_create_darwin(instance, alloc, renderer);
#elif defined(HAVE_LIBDRM)"""
assert "vn_renderer_create(struct vn_instance *instance,\n                   const VkAllocationCallbacks *alloc,\n                   struct vn_renderer **renderer)\n{\n#ifdef HAVE_LIBDRM" in h
h = h.replace(
    "vn_renderer_create(struct vn_instance *instance,\n                   const VkAllocationCallbacks *alloc,\n                   struct vn_renderer **renderer)\n{\n#ifdef HAVE_LIBDRM",
    body, 1)
vh.write_text(h)
print("Patched Mesa virtio/vulkan for Darwin Venus ICD")
PY

SDK="$(xcrun --sdk iphoneos --show-sdk-path)"
CC="$(xcrun --sdk iphoneos --find clang)"
CXX="$(xcrun --sdk iphoneos --find clang++)"
AR="$(xcrun --sdk iphoneos --find ar)"
STRIP="$(xcrun --sdk iphoneos --find strip)"
IOS_MIN="${IOS_MIN:-16.5}"
TARGET="${IOS_TARGET:-arm64e-apple-ios$IOS_MIN}"

cat > "$OUT/ios-cross.ini" <<EOF
[binaries]
c = '$CC'
cpp = '$CXX'
objc = '$CC'
objcpp = '$CXX'
ar = '$AR'
strip = '$STRIP'
pkg-config = 'false'

[built-in options]
c_args = ['-target', '$TARGET', '-isysroot', '$SDK', '-O2', '-Wno-deprecated-declarations']
cpp_args = ['-target', '$TARGET', '-isysroot', '$SDK', '-O2', '-Wno-deprecated-declarations']
objc_args = ['-target', '$TARGET', '-isysroot', '$SDK', '-O2', '-Wno-deprecated-declarations']
objcpp_args = ['-target', '$TARGET', '-isysroot', '$SDK', '-O2', '-Wno-deprecated-declarations']
c_link_args = ['-target', '$TARGET', '-isysroot', '$SDK']
cpp_link_args = ['-target', '$TARGET', '-isysroot', '$SDK']
objc_link_args = ['-target', '$TARGET', '-isysroot', '$SDK']
objcpp_link_args = ['-target', '$TARGET', '-isysroot', '$SDK']

[host_machine]
system = 'darwin'
cpu_family = 'aarch64'
cpu = 'arm64'
endian = 'little'
EOF

python3 - << 'PYEOF'
import pathlib, re

# 1. Mach-O weak_import instead of ELF weak for Vulkan entrypoints
p1 = pathlib.Path("out/v27-venus/mesa/src/vulkan/util/vk_entrypoints_gen.py")
s1 = p1.read_text()
s1_new = re.sub(r"__attribute__\s*\(\(\s*weak\s*\)\)", "__attribute__((weak_import))", s1)
p1.write_text(s1_new)
print("Patched vk_entrypoints_gen.py weak_import:", s1 != s1_new)

# 2. Scope Darwin dynamic_lookup + dead_strip ONLY to libvulkan_virtio
p2 = pathlib.Path("out/v27-venus/mesa/src/virtio/vulkan/meson.build")
s2 = p2.read_text()
def add_darwin_link_args(m):
    rhs = m.group(2).strip()
    if rhs.startswith("["):
        return m.group(1) + "['-Wl,-undefined,dynamic_lookup', '-Wl,-dead_strip'] + " + rhs
    return m.group(1) + "['-Wl,-undefined,dynamic_lookup', '-Wl,-dead_strip', " + rhs + "]"

s2_new, n = re.subn(r"(link_args\s*:\s*)([^,\n]+)", add_darwin_link_args, s2, count=1)
if n == 0:
    s2_new = s2.replace("'vulkan_virtio',", "'vulkan_virtio',\n  link_args : ['-Wl,-undefined,dynamic_lookup', '-Wl,-dead_strip'],", 1)
assert "dynamic_lookup" in s2_new and "\x01" not in s2_new, f"Unexpected meson.build patch result (n={n})"
p2.write_text(s2_new)
for line in s2_new.splitlines():
    if "dynamic_lookup" in line:
        print("Patched meson.build line:", line.strip())
PYEOF
meson setup "$MESA_BUILD" "$MESA_SRC" \
  --cross-file "$OUT/ios-cross.ini" \
  --buildtype=release \
  -Dplatforms= \
  -Dgallium-drivers= \
  -Dvulkan-drivers=virtio \
  -Dglx=disabled \
  -Degl=disabled \
  -Dgles1=disabled \
  -Dgles2=disabled \
  -Dopengl=false \
  -Dllvm=disabled \
  -Dshared-llvm=disabled \
  -Dxmlconfig=disabled \
  -Dzstd=disabled \
  -Dvalgrind=disabled \
  -Dlibunwind=disabled \
  -Dlmsensors=disabled \
  -Dbuild-tests=false

ninja -C "$MESA_BUILD" src/virtio/vulkan/libvulkan_virtio.dylib
cp "$MESA_BUILD/src/virtio/vulkan/libvulkan_virtio.dylib" "$OUT/libvulkan_virtio.dylib"
ls -lh "$OUT/libvulkan_virtio.dylib"
nm -gU "$OUT/libvulkan_virtio.dylib" | grep -E "vk_icdGetInstanceProcAddr|vkGetInstanceProcAddr" | head -n 10