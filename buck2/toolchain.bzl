"""The Rust toolchain that makes Buck2's Rust rules run `korsai-driver`."""

load("@prelude//rust:rust_toolchain.bzl", "PanicRuntime", "RustToolchainInfo")

_URL = "https://github.com/PfauLabs/korsai/releases/download/v{version}/{name}.{ext}"

KorsaiToolchainInfo = provider(
    doc = "What `korsai_test` needs from the toolchain that extracted the facts.",
    fields = {
        "korsai": provider_field(RunInfo),
        "third_party": provider_field(list[str]),
    },
)

def _by_host(values: dict[str, typing.Any]):
    """Selects the value of the platform that runs the tools, by its Rust triple."""

    def pick(**cpus):
        return select({"prelude//cpu:" + cpu: values[triple] for cpu, triple in cpus.items() if triple in values})

    return select({
        "prelude//os:linux": pick(arm64 = "aarch64-unknown-linux-gnu", x86_64 = "x86_64-unknown-linux-gnu"),
        "prelude//os:macos": pick(arm64 = "aarch64-apple-darwin", x86_64 = "x86_64-apple-darwin"),
        "prelude//os:windows": pick(x86_64 = "x86_64-pc-windows-msvc"),
    })

_TRIPLES = [
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
]

def korsai_bundle(name: str, version: str, sha256s: dict[str, str], url_template: str = _URL, **kwargs):
    """Downloads the korsai release bundle of the host.

    Args:
        version: the release, without the leading `v`.
        sha256s: Rust triple to the digest in that release's `SHA256SUMS.txt`, for each platform
            that builds the project.
        url_template: where the archives are, with `{version}`, `{name}` and `{ext}` filled in.
    """
    unknown = [triple for triple in sha256s if triple not in _TRIPLES]
    if unknown:
        fail("korsai has no bundle for {}; it has {}".format(unknown, _TRIPLES))
    archives = {triple: "korsai-{}-{}".format(version, triple) for triple in sha256s}
    ext = {triple: "zip" if "windows" in triple else "tar.gz" for triple in sha256s}
    native.http_archive(
        name = name,
        urls = _by_host({
            triple: [url_template.format(version = version, name = archive, ext = ext[triple])]
            for triple, archive in archives.items()
        }),
        sha256 = _by_host(sha256s),
        strip_prefix = _by_host(archives),
        type = _by_host(ext),
        **kwargs
    )

def _korsai_rust_toolchain_impl(ctx: AnalysisContext) -> list[Provider]:
    bundle = ctx.attrs.bundle[DefaultInfo].default_outputs[0]
    exe = ".exe" if "windows" in ctx.attrs.triple else ""

    def tool(name: str, flags = []) -> RunInfo:
        # The prelude writes the clippy command into a script, one line per argument.
        return RunInfo(args = cmd_args(cmd_args(bundle.project("bin/" + name + exe), flags, delimiter = " "), hidden = bundle))

    return [
        DefaultInfo(),
        KorsaiToolchainInfo(
            korsai = tool("korsai"),
            third_party = ctx.attrs.third_party,
        ),
        RustToolchainInfo(
            # The prelude gives clippy the whole command line of a crate and declares its
            # metadata as an output, where the driver writes the facts.
            clippy_driver = tool(
                "korsai-driver",
                ["--korsai-discover"] + ["--korsai-third-party=" + directory for directory in ctx.attrs.third_party],
            ),
            compiler = tool("rustc"),
            default_edition = ctx.attrs.default_edition,
            nightly_features = True,
            panic_runtime = PanicRuntime("unwind"),
            rustc_flags = ctx.attrs.rustc_flags,
            rustc_target_triple = ctx.attrs.triple,
            # Not in the bundle: the prelude wants a value, and only documentation targets run it.
            rustdoc = tool("rustdoc"),
            sysroot_path = bundle,
        ),
    ]

_korsai_rust_toolchain = rule(
    impl = _korsai_rust_toolchain_impl,
    attrs = {
        "bundle": attrs.exec_dep(),
        "default_edition": attrs.option(attrs.string(), default = None),
        "rustc_flags": attrs.list(attrs.arg(), default = []),
        "third_party": attrs.list(attrs.string()),
        "triple": attrs.string(),
    },
    is_toolchain_rule = True,
)

def korsai_rust_toolchain(name: str, bundle: str, third_party: list[str] = ["third-party"], **kwargs):
    """A Rust toolchain on korsai's own compiler, whose `clippy_driver` is `korsai-driver`.

    Args:
        bundle: a `korsai_bundle`, or any target whose output is an unpacked bundle.
        third_party: directories, relative to the project root, whose crates are not yours.
        default_edition, rustc_flags: as on your normal Rust toolchain.
    """
    _korsai_rust_toolchain(
        name = name,
        bundle = bundle,
        third_party = [directory.strip("/") for directory in third_party],
        triple = _by_host({triple: triple for triple in _TRIPLES}),
        **kwargs
    )
