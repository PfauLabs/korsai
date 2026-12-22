use std::collections::{HashMap, HashSet};

use crate::facts::{
    BoundKind, GenericParam, InstanceArg, ItemId, ItemKind, NodeId, ParamDecl, Program,
    TestInstance, TyArg,
};
use crate::lints::report::{counted, handwritten, item_display, legit};
use crate::lints::{Diagnostic, Lint, Location};
use crate::wire::WireArgKind as ArgKind;

const MOST_TEST_TYPES: usize = 3;

/// Type parameters of workspace functions and types that production code fills with one
/// concrete type only, directly or through other generics. Fillers beside that type
/// (`PhantomData`, marker types without associated types or constants of their own, `()` for a
/// parameter of a type) do not count.
pub fn check(program: &Program) -> Vec<Diagnostic> {
    let mut direct: HashMap<GenericParam, usize> = HashMap::new();
    for instantiation in &program.instantiations {
        *direct.entry(instantiation.param).or_default() += 1;
    }
    let dispatch = DispatchPoints::new(program);
    program
        .generic_params
        .iter()
        .filter_map(|(&param, decl)| report(program, param, decl, &direct, &dispatch))
        .collect()
}

/// The parameters that a trait with several production implementors bounds: the generic is
/// the dispatch point of that trait.
struct DispatchPoints(HashSet<GenericParam>);

impl DispatchPoints {
    fn new(program: &Program) -> Self {
        let mut implementors: HashMap<ItemId, usize> = HashMap::new();
        for imp in program.trait_impls.iter().filter(|imp| !imp.test) {
            *implementors.entry(imp.trait_item).or_default() += 1;
        }
        Self(
            program
                .bound_sites
                .iter()
                .filter_map(|site| match site.kind {
                    BoundKind::Param(param)
                        if implementors
                            .get(&site.trait_item)
                            .is_some_and(|&count| count >= 2) =>
                    {
                        Some(param)
                    }
                    _ => None,
                })
                .collect(),
        )
    }
}

fn report(
    program: &Program,
    param: GenericParam,
    decl: &ParamDecl,
    direct: &HashMap<GenericParam, usize>,
    dispatch: &DispatchPoints,
) -> Option<Diagnostic> {
    if decl.closure_output || decl.forwarded_only || dispatch.0.contains(&param) {
        return None;
    }
    let owner = program.item(param.owner)?;
    if !matches!(owner.kind, ItemKind::Function | ItemKind::Type)
        || !handwritten(program, owner)
        || program.filled_by_dispatch(param.owner)
        || program.used_outside(param.owner)
    {
        return None;
    }
    let set = program.instance_sets.get(&param).filter(|set| !set.open)?;
    let (only, ignored) = match (set.counted.len(), set.fillers.len()) {
        (1, _) => (set.counted.values().next()?, set.fillers.values().collect()),
        (0, 1) => (set.fillers.values().next()?, Vec::new()),
        _ => return None,
    };
    if tests_fill_another_type(program, param, only, &ignored) {
        return None;
    }
    if let Some(arg_key) = only.key
        && let Some(owner_pkg) = program.tree.package_of(owner.owner)
        && let Some(arg_pkg) = program
            .item(arg_key)
            .and_then(|item| program.tree.package_of(item.owner))
        && !reachable_package(program, owner_pkg, arg_pkg)
    {
        return None;
    }
    let name = item_display(program, param.owner)?;
    let file = program.file(decl.file?)?;
    let mut evidence = vec![format!(
        "production code gives `{}` of `{name}` only `{}`: {}",
        decl.name,
        only.text,
        origin(program, only)
    )];
    if !ignored.is_empty() {
        let mut texts: Vec<String> = ignored
            .iter()
            .map(|arg| format!("`{}`", arg.text))
            .collect();
        texts.sort();
        texts.dedup();
        evidence.push(format!(
            "these types beside it fill the parameter without a use of their own and do not count: {}",
            texts.join(", ")
        ));
    }
    evidence.push(format!(
        "production code gives the parameter an argument directly in {}",
        counted(direct.get(&param).copied().unwrap_or(0), "place")
    ));
    let in_tests = test_types(program, param, only, &ignored);
    if !in_tests.is_empty() {
        evidence.push(format!("tests also use: {}", in_tests.join(", ")));
    }
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::SingleInstantiationGeneric,
        key: format!("{name}<{}>", decl.name),
        message: format!(
            "type parameter `{}` of `{name}` takes one type only, `{}`",
            decl.name, only.text
        ),
        location: Some(Location::at(file.path.clone(), decl.line, decl.column)),
        evidence,
        fix: fix_text(&decl.name, &only.text, &name, !in_tests.is_empty()),
        legit_if: legit(
            Lint::SingleInstantiationGeneric,
            if in_tests.is_empty() {
                "the parameter is an extension point that a second type fills soon, or that crates outside this workspace fill"
            } else {
                "the parameter is an extension point that a second type fills soon, or that crates outside this workspace fill, or the second type is the crate's one empty host for a kernel trait"
            },
        ),
    })
}

fn fix_text(param: &str, only: &str, owner: &str, tests_differ: bool) -> String {
    let base = format!("replace `{param}` with `{only}` in `{owner}` and delete the parameter");
    if tests_differ {
        format!(
            "{base}; the tests that use other types must then use `{only}` or a fixture built from it"
        )
    } else {
        base
    }
}

/// Test code fills the parameter with a second type of its own: one with fields or
/// variants, or one from outside the workspace (`usize` beside `f64`). A fieldless fake
/// that only fills the parameter does not count, like a marker in production code.
fn tests_fill_another_type(
    program: &Program,
    param: GenericParam,
    only: &InstanceArg,
    ignored: &[&InstanceArg],
) -> bool {
    let Some(uses) = program.test_instances.get(&param) else {
        return false;
    };
    uses.values().any(|used| {
        used.kind == ArgKind::Named
            && used.text != only.text
            && ignored.iter().all(|arg| arg.text != used.text)
            && used
                .key
                .is_none_or(|key| program.with_members.contains(&key))
    })
}

/// The other types that only test code fills the parameter with, each with its first place. A
/// `--test` unit compiles the production code too.
fn test_types(
    program: &Program,
    param: GenericParam,
    only: &InstanceArg,
    ignored: &[&InstanceArg],
) -> Vec<String> {
    let Some(uses) = program.test_instances.get(&param) else {
        return Vec::new();
    };
    let in_production: HashSet<&str> = program
        .instantiations
        .iter()
        .filter(|instantiation| instantiation.param == param)
        .filter_map(|instantiation| match &instantiation.arg {
            TyArg::Type { text, .. } => Some(text.as_str()),
            TyArg::Param(_) | TyArg::Opaque => None,
        })
        .collect();
    let mut found: Vec<&TestInstance> = uses
        .values()
        .filter(|used| {
            used.text != only.text
                && ignored.iter().all(|arg| arg.text != used.text)
                && !in_production.contains(used.text.as_str())
        })
        .collect();
    found.sort_by(|a, b| (&a.path, a.line, &a.text).cmp(&(&b.path, b.line, &b.text)));
    found
        .into_iter()
        .take(MOST_TEST_TYPES)
        .map(|used| format!("`{}` at {}:{}", used.text, used.path, used.line))
        .collect()
}

/// Whether `from` equals `target` or transitively depends on `target` via normal workspace
/// dependencies (so `from` can name types from `target` without a Cargo cycle or new edge).
fn reachable_package(program: &Program, from: NodeId, target: NodeId) -> bool {
    if from == target {
        return true;
    }
    let mut visited: HashSet<NodeId> = HashSet::from([from]);
    let mut stack = vec![from];
    while let Some(node) = stack.pop() {
        for &dep in program.workspace_deps.get(&node).into_iter().flatten() {
            if dep == target {
                return true;
            }
            if visited.insert(dep) {
                stack.push(dep);
            }
        }
    }
    false
}

fn origin(program: &Program, arg: &InstanceArg) -> String {
    if let Some((file, line, column)) = arg.site
        && let Some(file) = program.file(file)
    {
        return format!("at {}:{line}:{column}", file.path);
    }
    let through = arg.via.and_then(|via| {
        let owner = item_display(program, via.owner)?;
        let name = &program.generic_params.get(&via)?.name;
        Some(format!("through `{name}` of `{owner}`"))
    });
    through.unwrap_or_else(|| "through another generic item".to_owned())
}
