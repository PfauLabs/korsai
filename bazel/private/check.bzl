"""Whole-workspace Phase 2 Bazel rules (`korsai_test` and `korsai_check`)."""

load("//bazel/private:aspect.bzl", "KorsaiInfo", "korsai_aspect")

_COMMON_ATTRS = {
    "baseline": attr.label(
        allow_single_file = True,
        doc = "Optional baseline JSON file passed to `--baseline`.",
    ),
    "build_only_packages": attr.string_list(
        default = [],
        doc = "Library packages used only at build time (build scripts / codegen).",
    ),
    "config": attr.label(
        allow_single_file = True,
        doc = "Optional `korsai.toml` config file placed at the workspace root.",
    ),
    "deps": attr.label_list(
        aspects = [korsai_aspect],
        doc = "Workspace Rust targets (libraries, binaries, unit/integration tests, proc-macros) to analyze together.",
        mandatory = True,
    ),
    "dev_only_features": attr.string_list_dict(
        default = {},
        doc = "Features enabled only via dev-dependencies (`package -> [features]`).",
    ),
    "dev_only_packages": attr.string_list(
        default = [],
        doc = "Library packages used only by tests.",
    ),
    "extra_args": attr.string_list(
        default = [],
        doc = "Additional CLI flags forwarded to `korsai check`.",
    ),
    "format": attr.string(
        default = "text",
        doc = "Output format: `text`, `json`, or `sarif`.",
        values = ["text", "json", "sarif"],
    ),
    "ignore": attr.string_list(
        default = [],
        doc = "Rule IDs to disable (`--ignore`).",
    ),
    "only": attr.string_list(
        default = [],
        doc = "Rule IDs to run exclusively (`--only`).",
    ),
    "profile": attr.string(
        default = "",
        doc = "Rule profile: `slop`, `architecture`, or `all`.",
        values = ["", "slop", "architecture", "all"],
    ),
    "publishable_packages": attr.string_list(
        default = [],
        doc = "Library packages whose `pub` API is external in library-only workspaces.",
    ),
    "registry_packages": attr.string_list(
        default = [],
        doc = "Library packages published to a registry (external API even when binaries exist).",
    ),
    "uncompiled_bin_packages": attr.string_list(
        default = [],
        doc = "Packages declaring a binary target that was not compiled in this check.",
    ),
}

def _collect_inputs(ctx):
    facts_sets = []
    src_sets = []
    edge_sets = []
    for dep in ctx.attr.deps:
        if KorsaiInfo not in dep:
            continue
        info = dep[KorsaiInfo]
        facts_sets.append(info.facts)
        src_sets.append(info.srcs)
        edge_sets.append(info.workspace_deps)

    facts_all = depset(transitive = facts_sets).to_list()
    srcs = depset(transitive = src_sets)
    edges = depset(transitive = edge_sets)

    if not facts_all:
        fail("{}: none of `deps` produced korsai facts (ensure `deps` includes workspace Rust targets).".format(ctx.label))

    # A proc-macro crate can be visited in both target and exec (`[for tool]`) configurations;
    # keep one deterministic facts file per logical target (`short_path`) so runfiles and Phase 2
    # never see duplicate units.
    seen_facts = {}
    unique_facts = []
    for f in sorted(facts_all, key = lambda x: (x.short_path, x.path)):
        if f.short_path in seen_facts:
            continue
        seen_facts[f.short_path] = True
        unique_facts.append(f)

    workspace_deps = {}
    for edge in edges.to_list():
        deps = workspace_deps.setdefault(edge.package, {})
        deps[edge.dep] = True
    sorted_deps = {
        pkg: sorted(deps.keys())
        for pkg, deps in sorted(workspace_deps.items())
    }
    return unique_facts, srcs, sorted_deps

def _workspace_metadata(ctx, workspace_deps):
    return {
        "publishable_packages": sorted(ctx.attr.publishable_packages),
        "registry_packages": sorted(ctx.attr.registry_packages),
        "dev_only_packages": sorted(ctx.attr.dev_only_packages),
        "build_only_packages": sorted(ctx.attr.build_only_packages),
        "uncompiled_bin_packages": sorted(ctx.attr.uncompiled_bin_packages),
        "workspace_deps": workspace_deps,
        "dev_only_features": {
            pkg: sorted(feats)
            for pkg, feats in sorted(ctx.attr.dev_only_features.items())
        },
    }

def _cli_args(ctx, manifest_path, baseline_path):
    args = ["check", ".", "--facts-manifest", manifest_path, "--format", ctx.attr.format]
    if ctx.attr.profile:
        args.extend(["--profile", ctx.attr.profile])
    for rule in ctx.attr.only:
        args.extend(["--only", rule])
    for rule in ctx.attr.ignore:
        args.extend(["--ignore", rule])
    if baseline_path:
        args.extend(["--baseline", baseline_path])
    args.extend(ctx.attr.extra_args)
    return args

def _shell_quote(value):
    return "'" + value.replace("'", "'\"'\"'") + "'"

def _korsai_test_impl(ctx):
    facts, srcs, workspace_deps = _collect_inputs(ctx)
    korsai_tc = ctx.toolchains["@korsai//bazel:toolchain_type"]

    manifest_file = ctx.actions.declare_file(ctx.label.name + ".korsai-manifest.json")
    fact_short_paths = [f.short_path for f in facts]
    ctx.actions.write(
        output = manifest_file,
        content = json.encode({
            "version": 1,
            "facts": fact_short_paths,
            "workspace": _workspace_metadata(ctx, workspace_deps),
        }),
    )

    baseline_path = ctx.file.baseline.short_path if ctx.file.baseline else None
    cli_args = _cli_args(ctx, manifest_file.short_path, baseline_path)

    is_windows = korsai_tc.korsai.basename.endswith(".exe")
    if is_windows:
        runner = ctx.actions.declare_file(ctx.label.name + ".bat")
        quoted = " ".join(['"{}"'.format(a) for a in cli_args])
        ctx.actions.write(
            output = runner,
            content = "@echo off\r\n\"{bin}\" {args}\r\n".format(
                bin = korsai_tc.korsai.short_path.replace("/", "\\"),
                args = quoted,
            ),
            is_executable = True,
        )
    else:
        runner = ctx.actions.declare_file(ctx.label.name + ".sh")
        quoted = " ".join([_shell_quote(a) for a in cli_args])
        ctx.actions.write(
            output = runner,
            content = "#!/usr/bin/env bash\nset -euo pipefail\nexec {bin} {args}\n".format(
                bin = _shell_quote(korsai_tc.korsai.short_path),
                args = quoted,
            ),
            is_executable = True,
        )

    direct_runfiles = [korsai_tc.korsai, manifest_file]
    if ctx.file.config:
        if ctx.file.config.short_path != "korsai.toml":
            fail("{}: `config` must be a root `korsai.toml` (e.g. `//:korsai.toml`), got `{}`.".format(
                ctx.label,
                ctx.file.config.short_path,
            ))
        direct_runfiles.append(ctx.file.config)
    if ctx.file.baseline:
        direct_runfiles.append(ctx.file.baseline)

    runfiles = ctx.runfiles(
        files = direct_runfiles + facts,
        transitive_files = srcs,
    )
    return [DefaultInfo(executable = runner, runfiles = runfiles)]

korsai_test = rule(
    implementation = _korsai_test_impl,
    test = True,
    attrs = _COMMON_ATTRS,
    toolchains = ["@korsai//bazel:toolchain_type"],
    doc = "Runs whole-workspace `korsai check` as a Bazel test target over pre-extracted `*.korsai.json` facts.",
)

def _korsai_check_impl(ctx):
    facts, srcs, workspace_deps = _collect_inputs(ctx)
    korsai_tc = ctx.toolchains["@korsai//bazel:toolchain_type"]

    manifest_file = ctx.actions.declare_file(ctx.label.name + ".korsai-manifest.json")
    fact_paths = [f.path for f in facts]
    ctx.actions.write(
        output = manifest_file,
        content = json.encode({
            "version": 1,
            "facts": fact_paths,
            "workspace": _workspace_metadata(ctx, workspace_deps),
        }),
    )

    ok_file = ctx.actions.declare_file(ctx.label.name + ".korsai.ok")
    baseline_path = ctx.file.baseline.path if ctx.file.baseline else None
    cli_args = _cli_args(ctx, manifest_file.path, baseline_path)

    pw_args = ctx.actions.args()
    pw_args.add("--touch-file", ok_file)
    pw_args.add("--")
    pw_args.add(korsai_tc.korsai)
    pw_args.add_all(cli_args)

    direct_inputs = [manifest_file]
    if ctx.file.config:
        if ctx.file.config.short_path != "korsai.toml":
            fail("{}: `config` must be a root `korsai.toml` (e.g. `//:korsai.toml`), got `{}`.".format(
                ctx.label,
                ctx.file.config.short_path,
            ))
        direct_inputs.append(ctx.file.config)
    if ctx.file.baseline:
        direct_inputs.append(ctx.file.baseline)

    ctx.actions.run(
        executable = ctx.executable._process_wrapper,
        inputs = depset(direct_inputs + facts, transitive = [srcs]),
        tools = [korsai_tc.korsai],
        outputs = [ok_file],
        arguments = [pw_args],
        mnemonic = "KorsaiCheck",
        progress_message = "Running whole-workspace korsai check for %{label}",
        toolchain = "@korsai//bazel:toolchain_type",
    )
    return [DefaultInfo(files = depset([ok_file]))]

_CHECK_ATTRS = dict(_COMMON_ATTRS)
_CHECK_ATTRS["_process_wrapper"] = attr.label(
    default = Label("@rules_rust//util/process_wrapper"),
    executable = True,
    cfg = "exec",
)

_korsai_check = rule(
    implementation = _korsai_check_impl,
    attrs = _CHECK_ATTRS,
    toolchains = ["@korsai//bazel:toolchain_type"],
    doc = "Runs whole-workspace `korsai check` as a build action, producing a `.korsai.ok` marker when clean.",
)

def korsai_check(name, testonly = True, **kwargs):
    """Runs whole-workspace `korsai check` as a build action, producing a `.korsai.ok` marker when clean.

    Defaults `testonly = True` so `deps` can include `rust_test` targets for production-vs-test liveness analysis.
    """
    _korsai_check(name = name, testonly = testonly, **kwargs)
