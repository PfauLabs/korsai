"""Toolchain rule exposing the `korsai` and `korsai-driver` binaries."""

KorsaiToolchainInfo = provider(
    doc = "Provides the `korsai` analyzer binary, `korsai-driver`, and runtime libraries.",
    fields = {
        "driver": "File: the `korsai-driver` executable.",
        "driver_files": "depset[File]: `korsai-driver` plus the shared libraries it links against.",
        "korsai": "File: the `korsai` Phase 2 executable.",
        "rustc": "File: the matching bundled `rustc` executable.",
        "target_triple": "str: host/target triple of this bundle.",
    },
)

def _korsai_toolchain_impl(ctx):
    driver = ctx.executable.driver
    korsai = ctx.executable.korsai
    rustc = ctx.file.rustc
    driver_files = depset(
        [driver],
        transitive = [t.files for t in ctx.attr.driver_files],
    )
    info = KorsaiToolchainInfo(
        korsai = korsai,
        driver = driver,
        driver_files = driver_files,
        rustc = rustc,
        target_triple = ctx.attr.target_triple,
    )
    return [
        platform_common.ToolchainInfo(
            korsai_info = info,
            korsai = korsai,
            driver = driver,
            driver_files = driver_files,
            rustc = rustc,
            target_triple = ctx.attr.target_triple,
        ),
        info,
    ]

korsai_toolchain = rule(
    implementation = _korsai_toolchain_impl,
    doc = "Defines a toolchain providing `korsai` and `korsai-driver` from a standalone bundle.",
    attrs = {
        "driver": attr.label(
            allow_single_file = True,
            cfg = "exec",
            executable = True,
            mandatory = True,
        ),
        "driver_files": attr.label_list(
            allow_files = True,
            cfg = "exec",
            default = [],
        ),
        "korsai": attr.label(
            allow_single_file = True,
            cfg = "exec",
            executable = True,
            mandatory = True,
        ),
        "rustc": attr.label(
            allow_single_file = True,
            cfg = "exec",
            mandatory = True,
        ),
        "target_triple": attr.string(
            mandatory = True,
        ),
    },
)
