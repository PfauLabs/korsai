"""Repository rules that unpack standalone korsai bundles and register toolchains."""

PLATFORMS = {
    "x86_64-unknown-linux-gnu": struct(
        os = "@platforms//os:linux",
        cpu = "@platforms//cpu:x86_64",
        archive_ext = "tar.gz",
        binary_ext = "",
        dylib_ext = ".so",
        staticlib_ext = ".a",
        stdlib_linkflags = ["-lpthread", "-ldl"],
    ),
    "aarch64-unknown-linux-gnu": struct(
        os = "@platforms//os:linux",
        cpu = "@platforms//cpu:aarch64",
        archive_ext = "tar.gz",
        binary_ext = "",
        dylib_ext = ".so",
        staticlib_ext = ".a",
        stdlib_linkflags = ["-lpthread", "-ldl"],
    ),
    "aarch64-apple-darwin": struct(
        os = "@platforms//os:macos",
        cpu = "@platforms//cpu:aarch64",
        archive_ext = "tar.gz",
        binary_ext = "",
        dylib_ext = ".dylib",
        staticlib_ext = ".a",
        stdlib_linkflags = [],
    ),
    "x86_64-apple-darwin": struct(
        os = "@platforms//os:macos",
        cpu = "@platforms//cpu:x86_64",
        archive_ext = "tar.gz",
        binary_ext = "",
        dylib_ext = ".dylib",
        staticlib_ext = ".a",
        stdlib_linkflags = [],
    ),
    "x86_64-pc-windows-msvc": struct(
        os = "@platforms//os:windows",
        cpu = "@platforms//cpu:x86_64",
        archive_ext = "zip",
        binary_ext = ".exe",
        dylib_ext = ".dll",
        staticlib_ext = ".lib",
        stdlib_linkflags = [
            "advapi32.lib",
            "ws2_32.lib",
            "userenv.lib",
            "Bcrypt.lib",
            "ntdll.lib",
        ],
    ),
}

DEFAULT_URL_TEMPLATE = "https://github.com/PfauLabs/korsai/releases/download/v{version}/korsai-{version}-{triple}.{ext}"

_BUNDLE_BUILD_TEMPLATE = """\
load("@korsai//bazel:toolchain.bzl", "korsai_toolchain")
load("@rules_rust//rust:toolchain.bzl", "rust_stdlib_filegroup", "rust_toolchain")

package(default_visibility = ["//visibility:public"])

filegroup(
    name = "rustc_lib",
    srcs = glob(
        [
            "lib/*.so*",
            "lib/*.dylib",
            "bin/*.dll",
        ],
        allow_empty = True,
    ),
)

filegroup(
    name = "driver_files",
    srcs = [
        "bin/korsai-driver{binary_ext}",
    ] + glob(
        [
            "lib/*.so*",
            "lib/*.dylib",
            "bin/*.dll",
        ],
        allow_empty = True,
    ),
)

rust_stdlib_filegroup(
    name = "rust_std",
    srcs = glob(
        [
            "lib/rustlib/{triple}/lib/*",
        ],
        allow_empty = False,
    ),
)

rust_toolchain(
    name = "rust_toolchain_impl",
    binary_ext = "{binary_ext}",
    channel = "nightly",
    default_edition = "2021",
    dylib_ext = "{dylib_ext}",
    exec_triple = "{triple}",
    rust_std = ":rust_std",
    rustc = "bin/rustc{binary_ext}",
    rustc_lib = ":rustc_lib",
    staticlib_ext = "{staticlib_ext}",
    stdlib_linkflags = {stdlib_linkflags},
    target_triple = "{triple}",
    version = "nightly",
)

korsai_toolchain(
    name = "korsai_toolchain_impl",
    driver = "bin/korsai-driver{binary_ext}",
    driver_files = [":driver_files"],
    korsai = "bin/korsai{binary_ext}",
    rustc = "bin/rustc{binary_ext}",
    target_triple = "{triple}",
)
"""

def _write_bundle_build(repository_ctx, triple):
    if triple not in PLATFORMS:
        fail("Unsupported korsai bundle triple '{}'. Supported: {}".format(
            triple,
            ", ".join(sorted(PLATFORMS.keys())),
        ))
    plat = PLATFORMS[triple]
    repository_ctx.file(
        "BUILD.bazel",
        _BUNDLE_BUILD_TEMPLATE.format(
            triple = triple,
            binary_ext = plat.binary_ext,
            dylib_ext = plat.dylib_ext,
            staticlib_ext = plat.staticlib_ext,
            stdlib_linkflags = repr(plat.stdlib_linkflags),
        ),
    )

def _detect_bundle_triple(repository_ctx):
    rustlib_dir = repository_ctx.path("lib/rustlib")
    if not rustlib_dir.exists:
        fail("Expected `lib/rustlib/<triple>` inside korsai bundle, but `{}` does not exist.".format(rustlib_dir))
    entries = [entry.basename for entry in rustlib_dir.readdir() if entry.is_dir]
    if len(entries) != 1:
        fail("Expected exactly one target triple under `lib/rustlib/`, found: {}".format(entries))
    return entries[0]

def _korsai_bundle_repository_impl(repository_ctx):
    triple = repository_ctx.attr.triple
    plat = PLATFORMS[triple]
    version = repository_ctx.attr.version
    url = repository_ctx.attr.url_template.format(
        version = version,
        triple = triple,
        ext = plat.archive_ext,
    )
    strip_prefix = "korsai-{}-{}".format(version, triple)
    repository_ctx.download_and_extract(
        url = url,
        sha256 = repository_ctx.attr.sha256,
        stripPrefix = strip_prefix,
    )
    _write_bundle_build(repository_ctx, triple)

korsai_bundle_repository = repository_rule(
    implementation = _korsai_bundle_repository_impl,
    attrs = {
        "sha256": attr.string(default = ""),
        "triple": attr.string(mandatory = True),
        "url_template": attr.string(default = DEFAULT_URL_TEMPLATE),
        "version": attr.string(mandatory = True),
    },
)

def _korsai_local_bundle_repository_impl(repository_ctx):
    raw_path = repository_ctx.attr.path
    src = repository_ctx.path(raw_path)
    if not src.exists:
        fail("Local korsai bundle path does not exist: `{}`".format(src))

    if not src.is_dir:
        # Archive (.tar.gz or .zip) produced by scripts/package-bundle.sh.
        repository_ctx.extract(archive = src)
        entries = [entry for entry in repository_ctx.path(".").readdir() if entry.is_dir]
        if len(entries) == 1 and entries[0].get_child("bin").exists:
            inner = entries[0]
            for child in inner.readdir():
                repository_ctx.symlink(child, child.basename)
    else:
        for child in src.readdir():
            repository_ctx.symlink(child, child.basename)

    triple = repository_ctx.attr.triple or _detect_bundle_triple(repository_ctx)
    _write_bundle_build(repository_ctx, triple)

korsai_local_bundle_repository = repository_rule(
    implementation = _korsai_local_bundle_repository_impl,
    local = True,
    attrs = {
        "path": attr.string(mandatory = True),
        "triple": attr.string(default = ""),
    },
)

def _korsai_toolchains_hub_impl(repository_ctx):
    korsai_lines = ['package(default_visibility = ["//visibility:public"])\n']
    rust_lines = ['package(default_visibility = ["//visibility:public"])\n']

    for triple, repo_name in sorted(repository_ctx.attr.bundles.items()):
        plat = PLATFORMS[triple]
        safe = triple.replace("-", "_")
        korsai_lines.append("""\
toolchain(
    name = "korsai_{safe}",
    exec_compatible_with = [
        "{os}",
        "{cpu}",
    ],
    toolchain = "@{repo}//:korsai_toolchain_impl",
    toolchain_type = "@korsai//bazel:toolchain_type",
)
""".format(safe = safe, os = plat.os, cpu = plat.cpu, repo = repo_name))

        rust_lines.append("""\
toolchain(
    name = "rust_{safe}",
    exec_compatible_with = [
        "{os}",
        "{cpu}",
    ],
    target_compatible_with = [
        "{os}",
        "{cpu}",
    ],
    toolchain = "@{repo}//:rust_toolchain_impl",
    toolchain_type = "@rules_rust//rust:toolchain_type",
)
""".format(safe = safe, os = plat.os, cpu = plat.cpu, repo = repo_name))

    repository_ctx.file("BUILD.bazel", "\n".join(korsai_lines))
    repository_ctx.file("rust/BUILD.bazel", "\n".join(rust_lines))

korsai_toolchains_hub_repository = repository_rule(
    implementation = _korsai_toolchains_hub_impl,
    attrs = {
        "bundles": attr.string_dict(mandatory = True),
    },
)
