#!/usr/bin/env python3
"""Relax metal2vulkan-rt's device floor for Mali-G610 MC4 (r38p1 via Venus).

Mali-G610 lists no VK_EXT_robustness2 and none of the features below, so the
floor must not require them. Move each from REQUIRED to OPTIONAL (enabled where
the device reports it) and move VK_EXT_robustness2 from DEVICE_EXTENSIONS to
OPTIONAL_EXTENSIONS, so physical.check() stops failing SpringBoard and
MercuryPosterExtension.

Usage: patch-mali-metal-floor.py [FLOOR_RS]
FLOOR_RS defaults to out/m2v-rt/src/crates/metal2vulkan-runtime/src/floor.rs
(oneios-tool's metal-rt worktree), searched when the default is absent.
"""
from pathlib import Path
import re
import sys

ROBUSTNESS2_NAME = "ash::ext::robustness2::NAME"

# Features Mali-G610 lacks that floor.rs would otherwise require.
MALI_MISSING = [
    "robustness2.null_descriptor",
    "robustness2.robust_image_access2",
    "core.shader_int64",
    "core.vertex_pipeline_stores_and_atomics",
    "core.dual_src_blend",
    "core.logic_op",
    "core.multi_viewport",
    "core.shader_clip_distance",
    "core.shader_cull_distance",
    "core.wide_lines",
    "core.depth_bounds",
    "core.shader_float64",
    "core.texture_compression_bc",
    "core.fill_mode_non_solid",
    "vulkan12.shader_buffer_int64_atomics",
    "vulkan12.shader_shared_int64_atomics",
    "core.shader_tessellation_and_geometry_point_size",
    "core.alpha_to_one",
    "core.inherited_queries",
    "core.pipeline_statistics_query",
    "core.shader_resource_min_lod",
    "core.shader_resource_residency",
    "core.shader_storage_image_multisample",
    "core.sparse_binding",
    "core.sparse_residency_buffer",
    "core.sparse_residency_image2_d",
    "core.sparse_residency_image3_d",
    "core.sparse_residency2_samples",
    "core.sparse_residency4_samples",
    "core.sparse_residency8_samples",
    "core.sparse_residency16_samples",
    "core.sparse_residency_aliased",
    "core.variable_multisample_rate",
    "vulkan12.buffer_device_address_multi_device",
]

FLOOR_REL = "crates/metal2vulkan-runtime/src/floor.rs"


def find_floor_rs(arg):
    candidates = []
    if arg:
        candidates.append(Path(arg))
    candidates.append(Path("out/m2v-rt/src") / FLOOR_REL)
    for path in candidates:
        if path.is_file():
            return path
    hits = sorted(Path("out").glob("m*/src/" + FLOOR_REL))
    if hits:
        return hits[0]
    raise SystemExit(
        "patch-mali-metal-floor: floor.rs not found; pass its path "
        "(default out/m2v-rt/src/" + FLOOR_REL + ")"
    )


def block(src, name):
    match = re.search(
        r"(pub\(crate\) const " + re.escape(name) + r": &\[Feature\] = &\[)(.*?)(\n\];)",
        src,
        re.S,
    )
    if not match:
        raise SystemExit("patch-mali-metal-floor: no " + name + " block in floor.rs")
    return match


def is_mali_missing(line):
    return "feature!(" in line and any(
        re.search(r"feature!\(\s*" + re.escape(feature) + r"\b", line)
        for feature in MALI_MISSING
    )


def main():
    path = find_floor_rs(sys.argv[1] if len(sys.argv) > 1 else None)
    src = path.read_text(encoding="utf-8")

    required = block(src, "REQUIRED")
    missing_required = [line for line in required.group(2).splitlines() if is_mali_missing(line)]

    if not missing_required and ROBUSTNESS2_NAME not in src.split("pub const OPTIONAL_EXTENSIONS")[0].split("pub const DEVICE_EXTENSIONS")[1]:
        print(f"patch-mali-metal-floor: {path} already patched")
        return

    # 1. VK_EXT_robustness2: required extension -> optional extension.
    device_ext = re.search(
        r"(pub const DEVICE_EXTENSIONS: &\[&CStr\] = &\[\n)(.*?)(\n\];)",
        src,
        re.S,
    )
    optional_ext = re.search(
        r"(pub const OPTIONAL_EXTENSIONS: &\[&CStr\] = &\[\n)(.*?)(\n\];)",
        src,
        re.S,
    )
    if not device_ext or not optional_ext:
        raise SystemExit("patch-mali-metal-floor: no DEVICE_EXTENSIONS/OPTIONAL_EXTENSIONS")
    if ROBUSTNESS2_NAME in device_ext.group(2):
        src = src.replace(
            device_ext.group(0),
            device_ext.group(1)
            + "\n".join(
                line
                for line in device_ext.group(2).splitlines()
                if ROBUSTNESS2_NAME not in line and line.strip()
            )
            + device_ext.group(3),
            1,
        )
        optional_ext = re.search(
            r"(pub const OPTIONAL_EXTENSIONS: &\[&CStr\] = &\[\n)(.*?)(\n\];)",
            src,
            re.S,
        )
        src = src.replace(
            optional_ext.group(0),
            optional_ext.group(1)
            + "    "
            + ROBUSTNESS2_NAME
            + ",\n"
            + optional_ext.group(2)
            + optional_ext.group(3),
            1,
        )
        print(f"patch-mali-metal-floor: moved {ROBUSTNESS2_NAME} to OPTIONAL_EXTENSIONS")

    # 2. Move the Mali-missing features REQUIRED -> OPTIONAL.
    required = block(src, "REQUIRED")
    moved, keep = [], []
    for line in required.group(2).splitlines():
        (moved if is_mali_missing(line) else keep).append(line)
    if not moved:
        raise SystemExit(
            "patch-mali-metal-floor: REQUIRED holds no Mali-missing feature; "
            "floor.rs changed upstream, re-check MALI_MISSING"
        )
    src = src[: required.start(2)] + "\n".join(keep) + src[required.end(2) :]
    optional = block(src, "OPTIONAL")
    src = (
        src[: optional.start(2)]
        + optional.group(2)
        + "\n"
        + "\n".join(moved)
        + src[optional.end(2) :]
    )
    print(
        "patch-mali-metal-floor: moved "
        + str(len(moved))
        + " Mali-missing features to OPTIONAL: "
        + ", ".join(line.strip().rstrip(",") for line in moved)
    )

    path.write_text(src, encoding="utf-8")
    print(f"Patched {path}")


if __name__ == "__main__":
    main()
