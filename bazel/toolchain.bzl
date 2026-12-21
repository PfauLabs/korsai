"""Toolchain rule exposing the `korsai` and `korsai-driver` binaries."""

def _korsai_toolchain_impl(ctx):
    driver = ctx.executable.driver
    korsai = ctx.executable.korsai
    driver_files = depset(
        [driver],
        transitive = [t.files for t in ctx.attr.driver_files],
    )
    return [
        platform_common.ToolchainInfo(
            korsai = korsai,
            driver = driver,
            driver_files = driver_files,
        ),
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
    },
)
