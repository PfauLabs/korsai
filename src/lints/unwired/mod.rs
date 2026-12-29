mod left_out;

use std::collections::{BTreeMap, HashSet};

use self::left_out::used_in_other_builds;
use super::report::{
    HELD_IN_MIND, ancestors, bare_name, counted, delete_items, item_display, item_location,
    push_overflow,
};
use super::{Diagnostic, Lint, Location};
use crate::diagnostic::Edit;
use crate::facts::{ItemFlags, ItemId, ItemKind, Program, RefFlags, Visibility};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CrateAllowPolicy {
    Honor,
    Judge,
}

/// Shared workspace reference and production-liveness facts for `unwired-code`,
/// `crate_allow` and `fake-implementation`.
pub struct Liveness {
    refs: Refs,
    judged: Vec<bool>,
    alive: Vec<bool>,
    hidden_by_crate_allow: Vec<bool>,
}

impl Liveness {
    pub fn new(program: &Program, check_crate_allow: bool) -> Self {
        let refs = collect_refs(program);
        let elsewhere = used_in_other_builds(program);
        let (judged, alive) = compute_liveness(program, &refs, &elsewhere, CrateAllowPolicy::Honor);
        let hidden_by_crate_allow =
            if check_crate_allow && program.items.iter().any(|item| item.crate_allow.is_some()) {
                let (judged_all, alive_all) =
                    compute_liveness(program, &refs, &elsewhere, CrateAllowPolicy::Judge);
                program
                    .items
                    .iter()
                    .zip(judged_all.iter().zip(&alive_all))
                    .map(|(item, (&judged, &alive))| item.crate_allow.is_some() && judged && !alive)
                    .collect()
            } else {
                Vec::new()
            };
        Self {
            refs,
            judged,
            alive,
            hidden_by_crate_allow,
        }
    }

    pub fn is_reachable(&self, id: ItemId) -> bool {
        is_set(&self.alive, id)
    }

    pub fn has_hidden_by_crate_allow(&self) -> bool {
        self.hidden_by_crate_allow.iter().any(|&hidden| hidden)
    }

    pub fn is_hidden_by_crate_allow(&self, id: ItemId) -> bool {
        is_set(&self.hidden_by_crate_allow, id)
    }
}

/// Dead code is whatever production cannot reach: liveness spreads from the roots
/// (entry points, exported API of publishable libraries, dev-only packages, items that other
/// builds use, items the rule never judges) along production references, and each dead group is reported once.
pub fn check(program: &Program, liveness: &Liveness) -> Vec<Diagnostic> {
    let Liveness {
        refs,
        judged,
        alive,
        ..
    } = liveness;

    let dead = |id: ItemId| is_set(judged, id) && !is_set(alive, id);
    let mut diagnostics = Vec::new();
    let mut groups = Groups::new(program);
    for (id, item) in program.iter_items() {
        if !dead(id) {
            continue;
        }
        if item.flags.contains(ItemFlags::ALLOW_DEAD_CODE) {
            diagnostics.extend(report_suppressed(program, id));
            continue;
        }
        if let Some(parent) = nearest_judged_ancestor(program, judged, id)
            && groupable(program, parent, &dead)
        {
            groups.join(id, parent);
        }
    }
    // Dead code reached only from other dead code belongs to the same group; fields,
    // variants and trait impl members speak for the nearest judged item that holds them.
    for ((holder, holder_item), used) in program.iter_items().zip(&refs.uses) {
        if is_set(alive, holder) || holder_item.is_test() {
            continue;
        }
        let Some(from) = anchor(program, judged, holder).filter(|&a| groupable(program, a, &dead))
        else {
            continue;
        };
        for &target in used {
            if let Some(to) =
                anchor(program, judged, target).filter(|&a| groupable(program, a, &dead))
            {
                groups.join(from, to);
            }
        }
    }

    let mut test_refs = vec![0usize; program.items.len()];
    for (id, _) in program.iter_items() {
        let count = refs.test_direct.get(id.index()).copied().unwrap_or(0);
        if count > 0
            && let Some(target) = anchor(program, judged, id)
            && let Some(slot) = test_refs.get_mut(target.index())
        {
            *slot += count;
        }
    }

    let mut members: BTreeMap<ItemId, Vec<ItemId>> = BTreeMap::new();
    for (id, item) in program.iter_items() {
        if dead(id) && !item.flags.contains(ItemFlags::ALLOW_DEAD_CODE) {
            members.entry(groups.find(id)).or_default().push(id);
        }
    }
    diagnostics.extend(
        members
            .into_values()
            .filter_map(|group| report_group(program, refs, &test_refs, &group)),
    );
    diagnostics
}

/// Which items the rule judges and which of them production reaches. Under
/// [`CrateAllowPolicy::Judge`], items silenced only by a bare crate-root `#![allow(dead_code)]`
/// are judged too instead of acting as roots (what the allow hides, for `crate_allow`).
fn compute_liveness(
    program: &Program,
    refs: &Refs,
    elsewhere: &[ItemId],
    policy: CrateAllowPolicy,
) -> (Vec<bool>, Vec<bool>) {
    let judged: Vec<bool> = program
        .iter_items()
        .map(|(id, _)| is_judged(program, id, policy))
        .collect();
    let alive = sweep(program, refs, elsewhere, &judged);
    (judged, alive)
}

struct Refs {
    /// Production references, by holder.
    uses: Vec<Vec<ItemId>>,
    /// Production references to each item, from any holder.
    prod: Vec<usize>,
    /// Direct test references to each item (not rolled up to parents).
    test_direct: Vec<usize>,
}

fn collect_refs(program: &Program) -> Refs {
    let count = program.items.len();
    let mut refs = Refs {
        uses: vec![Vec::new(); count],
        prod: vec![0; count],
        test_direct: vec![0; count],
    };
    for reference in &program.references {
        if reference.holder == Some(reference.item) {
            continue;
        }
        // A member mentioning its own type (`fn f(&self) -> Self`) says nothing about the type.
        if let Some(holder) = reference.holder
            && is_ancestor(program, holder, reference.item)
        {
            continue;
        }
        let is_prod = !reference.flags.contains(RefFlags::TEST)
            && reference
                .holder
                .is_none_or(|holder| program.item(holder).is_some_and(|item| !item.is_test()));
        if !is_prod {
            if let Some(count) = refs.test_direct.get_mut(reference.item.index()) {
                *count += 1;
            }
            continue;
        }
        // Production references without a holder (e.g. module-level items) do not keep targets
        // alive; `impl` headers hold their own references and only wake targets once the impl
        // itself is live.
        if let Some(holder) = reference.holder
            && let Some(used) = refs.uses.get_mut(holder.index())
            && let Some(count) = refs.prod.get_mut(reference.item.index())
        {
            used.push(reference.item);
            *count += 1;
        }
    }
    for used in &mut refs.uses {
        used.sort_unstable();
        used.dedup();
    }
    refs
}

/// Items the rule may report: production functions, types and constants with a real
/// workspace location that no exemption covers. Everything else it never reports is a root.
fn is_judged(program: &Program, id: ItemId, policy: CrateAllowPolicy) -> bool {
    let Some(item) = program.item(id) else {
        return false;
    };
    if item.is_test()
        || !matches!(
            item.kind,
            ItemKind::Function | ItemKind::Type | ItemKind::Constant
        )
        || item.flags.contains(ItemFlags::TRAIT_IMPL)
        || (item.visibility != Visibility::Private && program.dev_only_gate(id).is_some())
    {
        return false;
    }
    // Generated outside the workspace (`include!(concat!(env!("OUT_DIR"), ..))`).
    if item
        .file
        .and_then(|file| program.file(file))
        .is_none_or(|file| file.generated || file.test)
    {
        return false;
    }
    let judge_crate_allowed = policy == CrateAllowPolicy::Judge;
    if item
        .flags
        .intersects(ItemFlags::ENTRY_OR_FFI | ItemFlags::FROM_MACRO)
        || (item.flags.contains(ItemFlags::DEAD_CODE_JUSTIFIED)
            && !(judge_crate_allowed && item.crate_allow.is_some()))
        || bare_name(program, id).is_some_and(|leaf| leaf.starts_with('_'))
    {
        return false;
    }
    if program.trait_ids.contains(&id)
        || item
            .parent
            .is_some_and(|parent| program.trait_ids.contains(&parent))
    {
        return false;
    }
    let package = program.tree.package_of(item.owner);
    let is_external_api = package.is_some_and(|pkg| program.is_external_api_package(pkg));
    let is_uncompiled_bin =
        package.is_some_and(|pkg| program.uncompiled_bin_packages.contains(&pkg));
    let is_dev_only = package.is_some_and(|pkg| program.dev_only_packages.contains(&pkg));
    !((item.flags.contains(ItemFlags::EXPORTED) && (is_external_api || is_uncompiled_bin))
        || is_dev_only)
}

fn is_root(program: &Program, judged: &[bool], id: ItemId) -> bool {
    let Some(item) = program.item(id) else {
        return false;
    };
    if item.is_test() || is_set(judged, id) {
        return false;
    }
    let is_trait_impl = item.flags.contains(ItemFlags::TRAIT_IMPL);
    match item.kind {
        // Fields and variants live with their type; trait impl members with their self
        // type, unless the impl is for a foreign or generic type (no local parent).
        ItemKind::Field | ItemKind::Variant => false,
        ItemKind::Impl => is_trait_impl && item.parent.is_none(),
        ItemKind::Function | ItemKind::Constant | ItemKind::Type => {
            !is_trait_impl || item.parent.is_none()
        }
    }
}

fn sweep(program: &Program, refs: &Refs, elsewhere: &[ItemId], judged: &[bool]) -> Vec<bool> {
    let count = program.items.len();
    let mut alive = vec![false; count];
    let mut stack: Vec<ItemId> = program
        .iter_items()
        .map(|(id, _)| id)
        .filter(|&id| is_root(program, judged, id))
        .chain(program.derive_used.iter().copied())
        .chain(elsewhere.iter().copied())
        .collect();
    while let Some(id) = stack.pop() {
        let Some(seen) = alive.get_mut(id.index()) else {
            continue;
        };
        if std::mem::replace(seen, true) {
            continue;
        }
        let Some(item) = program.item(id) else {
            continue;
        };
        // A used member keeps its type; a live type keeps its fields, variants, impl headers
        // (for `where`-clause types and aliases) and trait impls, but not its inherent methods:
        // those are children of the type and need their own production uses.
        stack.extend(item.parent);
        if let Some(used) = refs.uses.get(id.index()) {
            stack.extend(used.iter().copied());
        }
        stack.extend(program.children(id).iter().copied().filter(|&child| {
            program.item(child).is_some_and(|child| {
                matches!(
                    child.kind,
                    ItemKind::Field | ItemKind::Variant | ItemKind::Impl
                ) || child.flags.contains(ItemFlags::TRAIT_IMPL)
            })
        }));
    }
    alive
}

fn groupable(program: &Program, id: ItemId, dead: &impl Fn(ItemId) -> bool) -> bool {
    dead(id)
        && program
            .item(id)
            .is_some_and(|item| !item.flags.contains(ItemFlags::ALLOW_DEAD_CODE))
}

/// The judged item that speaks for `id`: itself, or its nearest judged ancestor.
fn anchor(program: &Program, judged: &[bool], id: ItemId) -> Option<ItemId> {
    if is_set(judged, id) {
        return Some(id);
    }
    nearest_judged_ancestor(program, judged, id)
}

fn nearest_judged_ancestor(program: &Program, judged: &[bool], id: ItemId) -> Option<ItemId> {
    ancestors(program, id)
        .skip(1)
        .find(|&parent| is_set(judged, parent))
}

struct Groups {
    parent: Vec<ItemId>,
}

impl Groups {
    fn new(program: &Program) -> Self {
        Self {
            parent: program.iter_items().map(|(id, _)| id).collect(),
        }
    }

    fn find(&mut self, id: ItemId) -> ItemId {
        let mut root = id;
        while let Some(&up) = self.parent.get(root.index())
            && up != root
        {
            root = up;
        }
        let mut at = id;
        while let Some(up) = self.parent.get_mut(at.index())
            && *up != root
        {
            at = std::mem::replace(up, root);
        }
        root
    }

    fn join(&mut self, a: ItemId, b: ItemId) {
        let (a, b) = (self.find(a), self.find(b));
        let (low, high) = if a <= b { (a, b) } else { (b, a) };
        if let Some(up) = self.parent.get_mut(high.index()) {
            *up = low;
        }
    }
}

fn report_suppressed(program: &Program, id: ItemId) -> Option<Diagnostic> {
    let name = item_display(program, id)?;
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::UnwiredCode,
        message: format!(
            "`{name}` is unused in production and suppressed with `#[allow(dead_code)]`"
        ),
        location: item_location(program, id),
        evidence: vec![
            "the `#[allow(dead_code)]` gives no `reason`, so it reads as hiding dead code"
                .to_owned(),
        ],
        fix: format!("delete `{name}`, or call it from production code and drop the allow"),
        legit_if: kept_on_purpose(&format!("`{name}`")),
        key: name,
    })
}

/// When unused items are fine: korsai cannot see every use.
fn kept_on_purpose(what: &str) -> String {
    format!(
        "{what} is used where korsai cannot see, such as by symbol name, through FFI, or by a build configuration not checked here; then add `#[allow(dead_code, reason = \"<reason>\")]`"
    )
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct MemberPlace<'a> {
    path: &'a str,
    line: u32,
    column: u32,
    name: String,
}

fn order_group_members<'a>(
    program: &'a Program,
    refs: &Refs,
    group: &[ItemId],
) -> Vec<(ItemId, MemberPlace<'a>)> {
    let in_group: HashSet<ItemId> = group.iter().copied().collect();
    let mut entered: HashSet<ItemId> = HashSet::new();
    for &holder in group {
        for &target in refs.uses.get(holder.index()).into_iter().flatten() {
            if in_group.contains(&target) {
                entered.insert(target);
            }
        }
    }
    let mut members: Vec<(ItemId, MemberPlace<'_>)> = group
        .iter()
        .filter_map(|&id| {
            let item = program.item(id)?;
            let path = item
                .file
                .and_then(|file| program.file(file))
                .map_or("", |file| file.path.as_str());
            let place = MemberPlace {
                path,
                line: item.line,
                column: item.column,
                name: item_display(program, id)?,
            };
            Some((id, place))
        })
        .collect();
    members.sort_by(|(_, a), (_, b)| a.cmp(b));
    // Lead with what nothing else in the group uses, types first: deleting it frees the rest.
    if let Some((lead_index, _)) = members.iter().enumerate().min_by_key(|&(_, &(id, _))| {
        (
            entered.contains(&id),
            program
                .item(id)
                .is_none_or(|item| item.kind != ItemKind::Type),
        )
    }) {
        let lead_entry = members.remove(lead_index);
        members.insert(0, lead_entry);
    }
    members
}

fn report_group(
    program: &Program,
    refs: &Refs,
    test_refs: &[usize],
    group: &[ItemId],
) -> Option<Diagnostic> {
    let members = order_group_members(program, refs, group);
    let &(lead, ref lead_place) = members.first()?;
    let name = lead_place.name.clone();
    let location = item_location(program, lead);
    let test_count: usize = group
        .iter()
        .filter_map(|id| test_refs.get(id.index()))
        .sum();

    if let [(only, _)] = members.as_slice() {
        return Some(report_single(
            program, refs, *only, name, location, test_count,
        ));
    }

    let size = counted(members.len(), "item");
    let message = if test_count > 0 {
        format!(
            "{size} around `{name}` are only referenced from tests ({})",
            counted(test_count, "test reference")
        )
    } else {
        format!("{size} around `{name}` are unreachable from production code")
    };
    let mut evidence: Vec<String> = members
        .iter()
        .take(HELD_IN_MIND)
        .map(|(id, place)| {
            let tests = test_refs.get(id.index()).copied().unwrap_or_default();
            let tested = if tests > 0 {
                format!(" ({})", counted(tests, "test reference"))
            } else {
                String::new()
            };
            // The lead is the finding's location.
            if *id == lead {
                format!("here: `{}`{tested}", place.name)
            } else {
                format!(
                    "{}:{}:{}: `{}`{tested}",
                    place.path, place.line, place.column, place.name
                )
            }
        })
        .collect();
    push_overflow(&mut evidence, members.len(), "more item");
    let ids: Vec<ItemId> = members.iter().map(|&(id, _)| id).collect();
    Some(Diagnostic {
        edits: deletion(program, test_count, &ids),
        declarations: Vec::new(),
        lint: Lint::UnwiredCode,
        message,
        location,
        evidence,
        fix: if test_count > 0 {
            format!(
                "delete these {size} and the tests that only exercise them, starting with `{name}`, which nothing else in the group uses; or call `{name}` from production code"
            )
        } else {
            format!(
                "delete these {size}, starting with `{name}`, which nothing else in the group uses; or call `{name}` from production code"
            )
        },
        legit_if: kept_on_purpose("the group"),
        key: name,
    })
}

/// Deletes `ids` when nothing refers to them, not a test (`references` counts those) and
/// not other unreachable code; else the finding needs a person.
fn deletion(program: &Program, references: usize, ids: &[ItemId]) -> Vec<Edit> {
    if references == 0 {
        delete_items(program, ids)
    } else {
        Vec::new()
    }
}

/// A dead item alone: no other unused item references it or is referenced by it.
fn report_single(
    program: &Program,
    refs: &Refs,
    only: ItemId,
    name: String,
    location: Option<Location>,
    test_count: usize,
) -> Diagnostic {
    let fix = if test_count > 0 {
        format!(
            "delete `{name}` and the tests that only exercise it, or call it from production code"
        )
    } else {
        format!("delete `{name}`, or call it from production code")
    };
    let unreachable = refs.prod.get(only.index()).copied().unwrap_or_default();
    let (message, evidence) = if test_count > 0 {
        (
            format!(
                "`{name}` is only referenced from tests ({})",
                counted(test_count, "test reference")
            ),
            format!(
                "{} and no production reference",
                counted(test_count, "test reference")
            ),
        )
    } else if unreachable > 0 {
        (
            format!("`{name}` is only referenced from code production never reaches"),
            format!(
                "{} from code that no binary `main`, entry point or public library API reaches",
                counted(unreachable, "reference")
            ),
        )
    } else {
        (
            format!("`{name}` is never referenced in production code"),
            "nothing references it outside its own definition".to_owned(),
        )
    };
    Diagnostic {
        edits: deletion(program, test_count + unreachable, &[only]),
        declarations: Vec::new(),
        lint: Lint::UnwiredCode,
        message,
        location,
        evidence: vec![evidence],
        fix,
        legit_if: kept_on_purpose(&format!("`{name}`")),
        key: name,
    }
}

fn is_ancestor(program: &Program, child: ItemId, candidate: ItemId) -> bool {
    ancestors(program, child)
        .skip(1)
        .any(|parent| parent == candidate)
}

fn is_set(flags: &[bool], id: ItemId) -> bool {
    flags.get(id.index()).copied().unwrap_or(false)
}
