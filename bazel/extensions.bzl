"""Bzlmod module extension for registering korsai bundles and toolchains."""

load(
    "//bazel/private:bundle.bzl",
    "DEFAULT_URL_TEMPLATE",
    "PLATFORMS",
    "korsai_bundle_repository",
    "korsai_local_bundle_repository",
    "korsai_toolchains_hub_repository",
)

def _host_triple(module_ctx):
    os_name = module_ctx.os.name.lower()
    arch = module_ctx.os.arch.lower()
    if arch in ("amd64", "x86_64"):
        cpu = "x86_64"
    elif arch in ("aarch64", "arm64"):
        cpu = "aarch64"
    else:
        fail("Unsupported host CPU architecture for korsai: {}".format(arch))

    if "mac" in os_name or "darwin" in os_name:
        return "{}-apple-darwin".format(cpu)
    if "linux" in os_name:
        return "{}-unknown-linux-gnu".format(cpu)
    if "win" in os_name:
        return "{}-pc-windows-msvc".format(cpu)
    fail("Unsupported host OS for korsai: {}".format(os_name))

def _korsai_extension_impl(module_ctx):
    downloads = []
    locals_ = []
    for mod in module_ctx.modules:
        if not mod.is_root:
            continue
        downloads.extend(mod.tags.download)
        locals_.extend(mod.tags.local_bundle)

    if len(downloads) + len(locals_) == 0:
        return module_ctx.extension_metadata(reproducible = True)
    if len(downloads) + len(locals_) > 1:
        fail("Configure at most one `korsai.download(...)` or `korsai.local_bundle(...)` tag in MODULE.bazel.")

    bundles = {}
    reproducible = True
    if downloads:
        tag = downloads[0]
        triples = tag.triples if tag.triples else sorted(PLATFORMS.keys())
        for triple in triples:
            if triple not in PLATFORMS:
                fail("Unsupported korsai triple '{}'. Supported: {}".format(
                    triple,
                    ", ".join(sorted(PLATFORMS.keys())),
                ))
            repo_name = "korsai_bundle_" + triple.replace("-", "_")
            korsai_bundle_repository(
                name = repo_name,
                version = tag.version,
                triple = triple,
                sha256 = tag.sha256s.get(triple, ""),
                url_template = tag.url_template,
            )
            bundles[triple] = repo_name
            if not tag.sha256s.get(triple):
                reproducible = False
    else:
        tag = locals_[0]
        reproducible = False
        bundle_path = tag.path
        if not bundle_path and tag.env_var:
            bundle_path = module_ctx.getenv(tag.env_var, "")
        if not bundle_path:
            fail("`korsai.local_bundle` requires either `path` or an environment variable set via `env_var`.")
        triple = tag.triple if tag.triple else _host_triple(module_ctx)
        if triple not in PLATFORMS:
            fail("Unsupported korsai triple '{}'. Supported: {}".format(
                triple,
                ", ".join(sorted(PLATFORMS.keys())),
            ))
        repo_name = "korsai_bundle_local"
        korsai_local_bundle_repository(
            name = repo_name,
            path = bundle_path,
            triple = triple,
        )
        bundles[triple] = repo_name

    korsai_toolchains_hub_repository(
        name = "korsai_toolchains",
        bundles = bundles,
    )

    return module_ctx.extension_metadata(
        reproducible = reproducible,
        root_module_direct_deps = ["korsai_toolchains"],
        root_module_direct_dev_deps = [],
    )

_download_tag = tag_class(
    doc = "Download official standalone korsai release bundles for supported host platforms.",
    attrs = {
        "sha256s": attr.string_dict(
            doc = "Optional map of target triple -> SHA-256 hex digest for hermetic downloads.",
            default = {},
        ),
        "triples": attr.string_list(
            doc = "Optional subset of target triples to declare. Defaults to all supported platforms.",
            default = [],
        ),
        "url_template": attr.string(
            doc = "Override download URL template (supports `{version}`, `{triple}`, `{ext}`).",
            default = DEFAULT_URL_TEMPLATE,
        ),
        "version": attr.string(
            doc = "korsai release version without leading `v`, e.g. `0.13.0`.",
            mandatory = True,
        ),
    },
)

_local_bundle_tag = tag_class(
    doc = "Use a local unpacked korsai bundle directory or archive produced by `scripts/package-bundle.sh`.",
    attrs = {
        "env_var": attr.string(
            doc = "Environment variable holding the path to a local korsai bundle (used when `path` is empty).",
            default = "",
        ),
        "path": attr.string(
            doc = "Absolute path to an unpacked korsai bundle directory or `.tar.gz`/`.zip` archive.",
            default = "",
        ),
        "triple": attr.string(
            doc = "Optional host triple override. Defaults to the current host triple.",
            default = "",
        ),
    },
)

korsai = module_extension(
    implementation = _korsai_extension_impl,
    tag_classes = {
        "download": _download_tag,
        "local_bundle": _local_bundle_tag,
    },
)
