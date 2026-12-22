"""`korsai_test`: whole-workspace Rust linting with korsai as a Buck2 test."""

load("@prelude//decls:toolchains_common.bzl", "toolchains_common")
load("@prelude//rust:outputs.bzl", "RustcExtraOutputsInfo")
load("@prelude//rust/rust-analyzer:provider.bzl", "RustAnalyzerInfo")
load(":toolchain.bzl", "KorsaiToolchainInfo")

_Unit = record(
    crate = str,
    deps = list[str],
    facts = Artifact,
    is_test = bool,
    label = TargetLabel,
    messages = Artifact,
    sources = Artifact,
)

# Whose crates to check: those of `cell` outside the `third_party` directories.
_Scope = record(
    cell = str,
    third_party = list[str],
)

def _in_scope(owner: Label, scope: _Scope) -> bool:
    if owner.cell != scope.cell:
        return False
    for directory in scope.third_party:
        if owner.package == directory or owner.package.startswith(directory + "/"):
            return False
    return True

def _crates(deps: list[Dependency]) -> list[(Artifact, Dependency)]:
    """The crates among `deps`, each with the output its facts go to.

    An alias carries the providers of the crate it stands for, so the output says whose crate it is.
    """
    return [
        (dep[RustcExtraOutputsInfo].clippy.product.output, dep)
        for dep in deps
        if RustcExtraOutputsInfo in dep and RustAnalyzerInfo in dep
    ]

def _crate_name(owner: Label, dep: Dependency) -> str:
    crate = dep[RustAnalyzerInfo].crate
    if crate.dynamic != None:
        fail("korsai does not support the dynamic crate name of `{}`".format(owner.raw_target()))
    return crate.simple

def _collect_units(deps: list[Dependency], scope: _Scope) -> list[_Unit]:
    units = {}
    seen = set()
    frontier = _crates(deps)

    # Starlark has neither `while` nor deep recursion; the graph is at most as deep as this.
    for _ in range(100000):
        if not frontier:
            break
        following = []
        for facts, dep in frontier:
            label = facts.owner.raw_target()

            # A proc macro can come in both the target and the execution configuration.
            if label in seen:
                continue
            seen.add(label)
            info = dep[RustAnalyzerInfo]
            crate_deps = _crates(info.rust_deps + info.available_proc_macros)
            following.extend(crate_deps)

            # A crate out of scope can still depend on one of yours.
            if not _in_scope(facts.owner, scope):
                continue
            units[label] = _Unit(
                crate = _crate_name(facts.owner, dep),
                deps = [_crate_name(dep_facts.owner, crate_dep) for dep_facts, crate_dep in crate_deps if _in_scope(dep_facts.owner, scope)],
                facts = facts,
                is_test = info.target_kind.value == "test",
                label = label,
                messages = dep[RustcExtraOutputsInfo].clippy.compile_output.diag_txt,
                sources = dep[DefaultInfo].sub_targets["sources"][DefaultInfo].default_outputs[0],
            )
        frontier = following
    return [units[label] for label in sorted(units.keys(), key = str)]

def _check_crate_names(units: list[_Unit]):
    """korsai tells crates apart by name; a library and a binary of one package may share theirs."""
    owners = {}
    for unit in units:
        if unit.is_test:
            continue
        other = owners.setdefault(unit.crate, unit.label)
        if other.package != unit.label.package:
            fail("`{}` and `{}` are both crate `{}`; rename one with `crate = ...`, or check them in separate `korsai_test` targets".format(
                other,
                unit.label,
                unit.crate,
            ))

def _korsai_test_impl(ctx: AnalysisContext) -> list[Provider]:
    toolchain = ctx.attrs._rust_toolchain.get(KorsaiToolchainInfo)
    if toolchain == None:
        fail("{}: `toolchains//:rust` is not a `korsai_rust_toolchain` with `korsai.enabled=true`; see docs/buck2.md in korsai".format(ctx.label.raw_target()))

    units = _collect_units(ctx.attrs.deps, _Scope(cell = ctx.label.cell, third_party = toolchain.third_party))
    if not units:
        fail("{}: `deps` holds no Rust crate outside {}".format(ctx.label.raw_target(), toolchain.third_party))
    _check_crate_names(units)

    workspace_deps = {}
    for unit in units:
        if not unit.is_test:
            edges = workspace_deps.setdefault(unit.crate, {})
            edges.update({dep: True for dep in unit.deps if dep != unit.crate})
    manifest = ctx.actions.write_json(
        "korsai-manifest.json",
        {
            "facts": [{"compiler_output": unit.messages, "path": unit.facts, "test": unit.is_test} for unit in units],
            "version": 1,
            "workspace": {
                "build_only_packages": ctx.attrs.build_only_packages,
                "dev_only_features": ctx.attrs.dev_only_features,
                "dev_only_packages": ctx.attrs.dev_only_packages,
                "publishable_packages": ctx.attrs.publishable_packages,
                "registry_packages": ctx.attrs.registry_packages,
                "uncompiled_bin_packages": ctx.attrs.uncompiled_bin_packages,
                "workspace_deps": {crate: sorted(deps.keys()) for crate, deps in workspace_deps.items()},
            },
        },
    )

    command = cmd_args(
        toolchain.korsai,
        "check",
        ".",
        cmd_args(manifest, format = "--facts-manifest={}"),
        "--format=" + ctx.attrs.format,
        ["--profile=" + ctx.attrs.profile] if ctx.attrs.profile else [],
        ["--only=" + rule for rule in ctx.attrs.only],
        ["--ignore=" + rule for rule in ctx.attrs.ignore],
        [cmd_args(ctx.attrs.baseline, format = "--baseline={}")] if ctx.attrs.baseline else [],
        ctx.attrs.extra_args,
        hidden = [[unit.facts, unit.messages, unit.sources] for unit in units] + ([ctx.attrs.config] if ctx.attrs.config else []),
    )
    return [
        DefaultInfo(default_output = manifest),
        RunInfo(args = command),
        ExternalRunnerTestInfo(
            type = "korsai",
            command = [command],
            labels = ctx.attrs.labels,
            run_from_project_root = True,
            use_project_relative_paths = True,
        ),
    ]

_korsai_test = rule(
    impl = _korsai_test_impl,
    attrs = {
        "baseline": attrs.option(attrs.source(), default = None, doc = "Baseline file for `--baseline`."),
        "build_only_packages": attrs.list(attrs.string(), default = [], doc = "Crates used only by build scripts and code generators."),
        "config": attrs.option(attrs.source(), default = None, doc = "The project's root `korsai.toml`, to rerun the test when it changes."),
        "deps": attrs.list(attrs.dep(), doc = "Rust targets to check. List the `rust_test` targets too, or code only they use looks dead."),
        "dev_only_features": attrs.dict(attrs.string(), attrs.list(attrs.string()), default = {}, doc = "Crate to the features only tests turn on."),
        "dev_only_packages": attrs.list(attrs.string(), default = [], doc = "Crates used only by tests."),
        "extra_args": attrs.list(attrs.string(), default = [], doc = "More flags for `korsai check`."),
        "format": attrs.enum(["text", "json", "sarif"], default = "text"),
        "ignore": attrs.list(attrs.string(), default = [], doc = "Rules to turn off."),
        "labels": attrs.list(attrs.string(), default = []),
        "only": attrs.list(attrs.string(), default = [], doc = "The only rules to run."),
        "profile": attrs.option(attrs.enum(["slop", "architecture", "all"]), default = None),
        "publishable_packages": attrs.list(attrs.string(), default = [], doc = "Libraries whose `pub` API is external while no binary is checked."),
        "registry_packages": attrs.list(attrs.string(), default = [], doc = "Libraries published to a registry."),
        "uncompiled_bin_packages": attrs.list(attrs.string(), default = [], doc = "Packages with a binary that `deps` leaves out."),
        "_rust_toolchain": toolchains_common.rust(),
    },
)

def korsai_test(name: str, target_compatible_with: list[str] = [], **kwargs):
    """Checks `deps` and every crate of yours they depend on as one program.

    `buck2 test -c korsai.enabled=true <target>` reports the findings, and `buck2 run` instead of
    `buck2 test` takes more flags for `korsai check` after `--`. Without the option the target is
    incompatible, so `buck2 test //...` skips it.
    """
    if read_root_config("cells", native.get_cell_name()) != ".":
        # The driver knows files by their path from the project root, this rule by their package.
        fail("define `korsai_test` in the root cell, not in `{}`".format(native.get_cell_name()))
    _korsai_test(
        name = name,
        target_compatible_with = target_compatible_with + ["korsai//buck2:enabled"],
        **kwargs
    )
