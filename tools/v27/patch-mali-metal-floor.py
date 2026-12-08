#!/usr/bin/env python3
from pathlib import Path
import re, sys

floor = Path(sys.argv[1])
src = floor.read_text(encoding="utf-8")

if "ash::ext::robustness2::NAME," in src:
    src = src.replace("    ash::ext::robustness2::NAME,
", "", 1)
    src = src.replace(
        "pub const OPTIONAL_EXTENSIONS: &[&CStr] = &[
",
        "pub const OPTIONAL_EXTENSIONS: &[&CStr] = &[
    ash::ext::robustness2::NAME,
",
        1,
    )

mali_missing = [
    "robustness2.null_descriptor",
    "core.shader_int64",
    "core.vertex_pipeline_stores_and_atomics",
    "core.dual_src_blend",
    "core.logic_op",
    "core.multi_viewport",
    "core.fill_mode_non_solid",
    "core.shader_clip_distance",
    "core.shader_cull_distance",
    "core.wide_lines",
    "core.depth_bounds",
    "core.shader_float64",
    "core.texture_compression_bc",
    "vulkan12.shader_buffer_int64_atomics",
    "vulkan12.shader_shared_int64_atomics",
]

req_m = re.search(r"(pub\(crate\) const REQUIRED: &\[Feature\] = &\[)(.*?)(
\];)", src, re.S)
opt_m = re.search(r"(pub\(crate\) const OPTIONAL: &\[Feature\] = &\[)(.*?)(
\];)", src, re.S)
if not req_m or not opt_m:
    raise SystemExit("Could not locate REQUIRED / OPTIONAL blocks in floor.rs")

moved, keep = [], []
for line in req_m.group(2).splitlines():
    if any(feat in line for feat in mali_missing) and "feature!" in line:
        moved.append(line)
    else:
        keep.append(line)

if moved:
    src = src[:req_m.start(2)] + "
".join(keep) + src[req_m.end(2):]
    opt_m = re.search(r"(pub\(crate\) const OPTIONAL: &\[Feature\] = &\[)(.*?)(
\];)", src, re.S)
    src = src[:opt_m.start(2)] + opt_m.group(2) + "
" + "
".join(moved) + src[opt_m.end(2):]

floor.write_text(src, encoding="utf-8")
print(f"Patched {floor}: moved {len(moved)} features to OPTIONAL")
