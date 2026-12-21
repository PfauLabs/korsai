"""Bazel aspect that extracts per-crate korsai facts via `korsai-driver`."""

load("@rules_rust//rust:rust_common.bzl", "rust_common")

KorsaiInfo = provider(
    doc = "Per-target and transitive korsai extraction artifacts collected across a Bazel build graph.",
    fields = {
        "facts": "depset[File]: all extracted `*.korsai.json` files.",
        "own_features": "list[str]: crate_features declared on this target (inherited by `rust_test(crate = ...)`).",
        "own_rustc_flags": "list[str]: rustc_flags declared on this target (inherited by `rust_test(crate = ...)`).",
        "srcs": "depset[File]: all workspace Rust source files for snippets and inline `korsai-ignore` comments.",
        "workspace_deps": "depset[struct]: transitive `(package, dep)` edges between workspace crates.",
        "workspace_libs": "depset[struct]: transitive `(package, manifest_dir, lib_crate)` descriptors for workspace libs.",
    },
)

_IGNORE_TAGS = {
    "no_korsai": True,
    "no_lint": True,
    "nolint": True,
}

def _is_workspace_target(label):
    return label.repo_name == "" and not label.workspace_root.startswith("external")

def _is_skipped_by_tags(ctx):
    for tag in getattr(ctx.rule.attr, "tags", []):
        if tag.replace("-", "_").lower() in _IGNORE_TAGS:
            return True
    return False

def _crate_info_for_target(target):
    if rust_common.crate_info in target:
        return target[rust_common.crate_info]
    if rust_common.test_crate_info in target:
        return target[rust_common.test_crate_info].crate
    return None

def _effective_kind(crate):
    wrapped = getattr(crate, "wrapped_crate_type", None)
    base_type = wrapped if wrapped else crate.type
    if crate.is_test and not wrapped:
        return "test"
    if base_type == "bin":
        return "bin"
    if base_type in ("lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"):
        return "lib"
    return "other"

def _crate_root_path(crate):
    root_path = getattr(crate, "root_path", None)
    if root_path:
        return "{}/{}".format(crate.root.path, root_path)
    return crate.root.path

def _collect_dep_variants(crate):
    raw = crate.deps.to_list() + crate.proc_macro_deps.to_list()
    out = []
    for dep in raw:
        crate_group = getattr(dep, "crate_group_info", None)
        if crate_group:
            out.extend(crate_group.dep_variant_infos.to_list())
        else:
            out.append(dep)
    return out

def _alias_map(crate):
    result = {}
    for target, alias in crate.aliases.items():
        if rust_common.crate_info in target:
            key = target[rust_common.crate_info].owner
        else:
            key = target.label
        result[key] = alias
    return result

def _artifact_for_extern(dep_crate):
    if dep_crate.type == "proc-macro":
        return dep_crate.output
    if getattr(dep_crate, "metadata", None):
        return dep_crate.metadata
    return dep_crate.output

def _collect_parent_korsai_infos(ctx):
    infos = []
    for attr_name in ("deps", "proc_macro_deps"):
        for dep in getattr(ctx.rule.attr, attr_name, []):
            if KorsaiInfo in dep:
                infos.append(dep[KorsaiInfo])
    wrapped_target = getattr(ctx.rule.attr, "crate", None)
    if wrapped_target != None and KorsaiInfo in wrapped_target:
        infos.append(wrapped_target[KorsaiInfo])
    return infos

def _expand_rustc_flags(ctx, raw_flags):
    if not raw_flags:
        return []
    targets = []
    for attr_name in ("data", "compile_data", "srcs"):
        targets.extend(getattr(ctx.rule.attr, attr_name, []))
    out = []
    for flag in raw_flags:
        expanded = ctx.expand_location(flag, targets)
        expanded = ctx.expand_make_variables("rustc_flags", expanded, {})
        out.append(expanded)
    return out

def _korsai_aspect_impl(target, ctx):
    dep_korsai_infos = _collect_parent_korsai_infos(ctx)
    passthrough = KorsaiInfo(
        facts = depset(transitive = [d.facts for d in dep_korsai_infos]),
        srcs = depset(transitive = [d.srcs for d in dep_korsai_infos]),
        workspace_libs = depset(transitive = [d.workspace_libs for d in dep_korsai_infos]),
        workspace_deps = depset(transitive = [d.workspace_deps for d in dep_korsai_infos]),
        own_features = [],
        own_rustc_flags = [],
    )

    if not _is_workspace_target(target.label) or _is_skipped_by_tags(ctx):
        return [passthrough]

    crate = _crate_info_for_target(target)
    if crate == None:
        return [passthrough]

    rust_toolchain = ctx.toolchains[rust_common.toolchain_type]
    korsai_tc = ctx.toolchains["@korsai//bazel:toolchain_type"]

    if rust_toolchain.sysroot_anchor.owner.repo_name != korsai_tc.driver.owner.repo_name:
        fail(
            "{}: active Rust toolchain ({}) does not match the korsai bundle ({}). ".format(
                target.label,
                rust_toolchain.sysroot_anchor.owner.repo_name,
                korsai_tc.driver.owner.repo_name,
            ) +
            "Run with `--config=korsai` (add `common:korsai --extra_toolchains=@korsai_toolchains//rust:all` to .bazelrc).",
        )

    target_kind = _effective_kind(crate)
    pkg = crate.name
    manifest_dir = target.label.package
    is_prod_lib = target_kind == "lib" and not crate.is_test

    own_lib = [struct(package = pkg, manifest_dir = manifest_dir, lib_crate = crate.name)] if is_prod_lib else []
    transitive_libs = depset(
        own_lib,
        transitive = [d.workspace_libs for d in dep_korsai_infos],
    )

    # Deduplicate workspace packages by package name while keeping deterministic order.
    seen_pkgs = {}
    packages = []
    for lib in sorted(transitive_libs.to_list(), key = lambda x: (x.package, x.manifest_dir, x.lib_crate)):
        if lib.package in seen_pkgs:
            continue
        seen_pkgs[lib.package] = True
        packages.append({
            "package": lib.package,
            "manifest_dir": lib.manifest_dir,
            "lib_crate": lib.lib_crate,
        })
    if pkg not in seen_pkgs:
        packages.append({
            "package": pkg,
            "manifest_dir": manifest_dir,
        })

    role = "Test" if target_kind == "test" else "Normal"
    plan_file = ctx.actions.declare_file(ctx.label.name + ".korsai.plan.json", sibling = crate.output)
    facts_file = ctx.actions.declare_file(ctx.label.name + ".korsai.json", sibling = crate.output)
    rmeta_file = ctx.actions.declare_file(ctx.label.name + ".korsai.rmeta", sibling = crate.output)

    ctx.actions.write(
        output = plan_file,
        content = json.encode({
            "packages": packages,
            "targets": [{
                "src_path": _crate_root_path(crate),
                "package": pkg,
                "crate_name": crate.name,
                "role": role,
                "target_kind": target_kind,
            }],
        }),
    )

    # Collect direct & transitive Rust dependencies from CrateInfo.
    dep_variants = _collect_dep_variants(crate)
    aliases = _alias_map(crate)

    externs = []
    direct_dep_files = []
    transitive_dep_sets = []
    search_dirs_set = {}
    build_info = None
    build_inputs = []

    for dv in dep_variants:
        if dv.build_info != None and build_info == None:
            build_info = dv.build_info
        if dv.crate_info == None:
            continue
        dep_crate = dv.crate_info
        dep_info = dv.dep_info
        extern_name = aliases.get(dep_crate.owner, dep_crate.name)
        artifact = _artifact_for_extern(dep_crate)
        externs.append((extern_name, artifact))
        direct_dep_files.append(artifact)
        search_dirs_set[artifact.dirname] = True
        if dep_info != None:
            transitive_dep_sets.append(dep_info.transitive_metadata_outputs)
            transitive_dep_sets.append(dep_info.transitive_proc_macro_outputs)
            transitive_dep_sets.append(dep_info.transitive_proc_macro_data)

    for extra in getattr(crate, "extra_named_deps", depset()).to_list():
        dep_crate = extra.dep
        artifact = _artifact_for_extern(dep_crate)
        externs.append((extra.name, artifact))
        direct_dep_files.append(artifact)
        search_dirs_set[artifact.dirname] = True

    transitive_dep_files = depset(direct_dep_files, transitive = transitive_dep_sets)
    for f in transitive_dep_files.to_list():
        search_dirs_set[f.dirname] = True

    # Inherit features and rustc_flags from wrapped crate on `rust_test(crate = ":lib")`.
    wrapped_target = getattr(ctx.rule.attr, "crate", None)
    inherited_features = wrapped_target[KorsaiInfo].own_features if (wrapped_target != None and KorsaiInfo in wrapped_target) else []
    inherited_flags = wrapped_target[KorsaiInfo].own_rustc_flags if (wrapped_target != None and KorsaiInfo in wrapped_target) else []

    own_features = list(getattr(ctx.rule.attr, "crate_features", []))
    all_features = []
    seen_feat = {}
    for feat in inherited_features + own_features:
        if feat not in seen_feat:
            seen_feat[feat] = True
            all_features.append(feat)

    own_rustc_flags = _expand_rustc_flags(ctx, getattr(ctx.rule.attr, "rustc_flags", []))
    all_rustc_flags = inherited_flags + own_rustc_flags

    # Assemble process_wrapper + korsai-driver arguments.
    pw_args = ctx.actions.args()
    pw_args.add("--subst", "pwd=${pwd}")

    if build_info != None:
        if build_info.out_dir != None:
            pw_args.add("--out-dir", build_info.out_dir)
            build_inputs.append(build_info.out_dir)
        if build_info.rustc_env != None:
            pw_args.add("--env-file", build_info.rustc_env)
            build_inputs.append(build_info.rustc_env)
        if build_info.flags != None:
            if build_info.out_dir != None:
                pw_args.add("--arg-file-out-dir", build_info.flags)
                pw_args.add(build_info.out_dir)
            else:
                pw_args.add("--arg-file", build_info.flags)
            build_inputs.append(build_info.flags)
        if getattr(build_info, "compile_data", None) != None:
            transitive_dep_sets.append(build_info.compile_data)

    for env_file in getattr(crate, "rustc_env_files", []):
        pw_args.add("--env-file", env_file)
        build_inputs.append(env_file)

    pw_args.add("--")
    pw_args.add(korsai_tc.driver)

    rustc_args = ctx.actions.args()
    rustc_args.set_param_file_format("multiline")
    rustc_args.use_param_file("@%s", use_always = False)

    rustc_args.add(_crate_root_path(crate))
    rustc_args.add("--crate-name=" + crate.name)
    rustc_args.add("--crate-type=" + crate.type)
    if crate.edition:
        rustc_args.add("--edition=" + crate.edition)
    rustc_args.add("--emit=metadata")
    rustc_args.add("-o", rmeta_file.path)
    rustc_args.add("--sysroot=" + rust_toolchain.sysroot)

    target_triple = rust_toolchain.exec_triple.str if crate.type == "proc-macro" else rust_toolchain.target_flag_value
    rustc_args.add("--target=" + target_triple)

    if crate.type == "proc-macro":
        rustc_args.add("--extern=proc_macro")

    if crate.is_test:
        rustc_args.add("--test")

    for feat in all_features:
        rustc_args.add("--cfg")
        rustc_args.add('feature="{}"'.format(feat))

    for d in sorted(search_dirs_set.keys()):
        rustc_args.add("-Ldependency=" + d)

    # Deduplicate --extern entries by name while preserving deterministic order.
    seen_extern = {}
    for name, artifact in sorted(externs, key = lambda item: (item[0], item[1].path)):
        if name in seen_extern:
            continue
        seen_extern[name] = True
        rustc_args.add("--extern={}={}".format(name, artifact.path))

    rustc_args.add_all(all_rustc_flags)

    env = dict(getattr(crate, "rustc_env", {}))
    env["CARGO_PKG_NAME"] = env.get("CARGO_PKG_NAME", crate.name)
    if manifest_dir:
        env["CARGO_MANIFEST_DIR"] = env.get("CARGO_MANIFEST_DIR", "${pwd}/" + manifest_dir)
    else:
        env["CARGO_MANIFEST_DIR"] = env.get("CARGO_MANIFEST_DIR", "${pwd}")
    env["KORSAI_PLAN"] = plan_file.path
    env["KORSAI_FACTS_OUT"] = facts_file.path

    inputs = depset(
        [plan_file] + build_inputs,
        transitive = [
            crate.srcs,
            crate.compile_data,
            transitive_dep_files,
            rust_toolchain.all_files,
        ] + transitive_dep_sets,
    )

    ctx.actions.run(
        executable = ctx.executable._process_wrapper,
        inputs = inputs,
        tools = korsai_tc.driver_files,
        outputs = [facts_file, rmeta_file],
        arguments = [pw_args, rustc_args],
        env = env,
        mnemonic = "KorsaiExtract",
        progress_message = "Extracting korsai facts for %{label}",
        toolchain = "@korsai//bazel:toolchain_type",
    )

    direct_edges = []
    if not crate.is_test:
        for dep in getattr(ctx.rule.attr, "deps", []):
            if not _is_workspace_target(dep.label):
                continue
            dep_crate = _crate_info_for_target(dep)
            if dep_crate != None and dep_crate.name != pkg:
                direct_edges.append(struct(package = pkg, dep = dep_crate.name))

    return [
        KorsaiInfo(
            facts = depset([facts_file], transitive = [d.facts for d in dep_korsai_infos]),
            srcs = depset(transitive = [crate.srcs] + [d.srcs for d in dep_korsai_infos]),
            workspace_libs = transitive_libs,
            workspace_deps = depset(direct_edges, transitive = [d.workspace_deps for d in dep_korsai_infos]),
            own_features = all_features,
            own_rustc_flags = all_rustc_flags,
        ),
        OutputGroupInfo(
            korsai_facts = depset([facts_file], transitive = [d.facts for d in dep_korsai_infos]),
        ),
    ]

korsai_aspect = aspect(
    implementation = _korsai_aspect_impl,
    attr_aspects = [
        "crate",
        "deps",
        "proc_macro_deps",
    ],
    attrs = {
        "_process_wrapper": attr.label(
            default = Label("@rules_rust//util/process_wrapper"),
            executable = True,
            cfg = "exec",
        ),
    },
    toolchains = [
        "@korsai//bazel:toolchain_type",
        str(rust_common.toolchain_type),
    ],
    provides = [KorsaiInfo],
    doc = "Extracts per-crate `*.korsai.json` facts for workspace Rust targets using `korsai-driver`.",
)
