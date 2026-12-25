use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

mod locks;
mod lookups;

pub use lookups::check as check_lookups;

use super::report::{
    Site, clickable, counted, is_production_fn, is_production_node, item_display, item_location,
    legit, production_callees, summarize_sites,
};
use super::{Diagnostic, Lint, Location};
use crate::facts::{
    FileId, ItemFlags, ItemId, ItemKind, LookupKind, PanicKind, PanicSite, Program,
};
use crate::models::normalize_crate_name;
use crate::settings::{AllowPanic, PanicReachableOptions};
use locks::{Locks, Row};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallPanic {
    RefCellBorrowMut,
    RefCellBorrow,
    DurationFromSecsFloat,
    Other,
}

fn classify_call_panic(call: &str) -> CallPanic {
    if call.starts_with("RefCell::borrow_mut") {
        CallPanic::RefCellBorrowMut
    } else if call.starts_with("RefCell::borrow") {
        CallPanic::RefCellBorrow
    } else if call.starts_with("Duration::from_secs_f") {
        CallPanic::DurationFromSecsFloat
    } else {
        CallPanic::Other
    }
}

fn when_it_panics(site: &PanicSite) -> String {
    if let Some(lookup) = &site.lookup {
        let method = &lookup.method;
        return match lookup.kind {
            LookupKind::End => format!("panics when `{method}` finds the collection empty"),
            LookupKind::Endless => format!(
                "panics if `{method}` over a range without an end returns `None`, which only its type allows"
            ),
            LookupKind::Table | LookupKind::ConstTable => {
                format!("panics when `{method}` finds no row of the table")
            }
            LookupKind::Search => format!("panics when `{method}` finds nothing"),
            LookupKind::KeySeen | LookupKind::Key => {
                format!("panics when `{method}` finds nothing for the key")
            }
        };
    }
    let text = match site.kind {
        PanicKind::Unwrap => "panics on `None` or `Err`",
        PanicKind::Poisoned => "panics when an earlier holder of the lock panicked",
        PanicKind::Indexing => "panics when the index is out of bounds or the key is missing",
        PanicKind::Macro => "panics whenever this code runs",
        PanicKind::Assert => "panics when the condition does not hold",
        PanicKind::Call => match classify_call_panic(&site.call) {
            CallPanic::RefCellBorrowMut => "panics if the `RefCell` is already borrowed",
            CallPanic::RefCellBorrow => "panics if the `RefCell` is already mutably borrowed",
            CallPanic::DurationFromSecsFloat => {
                "panics if the seconds are negative, NaN, infinite, or overflow `Duration`"
            }
            CallPanic::Other => "panics on some arguments",
        },
    };
    text.to_owned()
}

/// What a finding is about: the panics of one function, or those that one workspace
/// `macro_rules!` writes into every function that calls it.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Subject<'p> {
    Function(ItemId),
    Macro(&'p str),
}

/// `lookups_elsewhere`: `unwrap-on-lookup` runs too and reports the `unwrap`s of lookups.
pub fn check(
    program: &Program,
    options: &PanicReachableOptions,
    lookups_elsewhere: bool,
) -> Vec<Diagnostic> {
    let mut kept: Vec<&PanicSite> = Vec::new();
    for site in &program.panic_sites {
        if is_ignored(site, options) || lookups_elsewhere && lookups::is_lookup(site) {
            continue;
        }
        let Some(file) = program.file(site.file) else {
            continue;
        };
        if file.generated || file.test {
            continue;
        }
        if site
            .holder
            .is_some_and(|holder| is_production_node(program, holder))
        {
            kept.push(site);
        }
    }
    if kept.is_empty() {
        return Vec::new();
    }
    let callees = production_callees(program);
    let reached = reach_from_public_api(program, &callees);
    let called = called_unannounced(program, &reached, &callees);
    kept.retain(|site| {
        !site.declared || site.holder.is_some_and(|holder| called.contains(&holder))
    });
    let locks = Locks::build(program, &callees);
    kept.retain(|site| !locks.proves(site));
    let copies = one_function_per_place(&reached, &kept);
    let mut sites: BTreeMap<(Subject<'_>, FileId), Vec<&PanicSite>> = BTreeMap::new();
    for site in kept {
        let subject = match site.macro_body.as_deref() {
            Some(name) => Subject::Macro(name),
            None => match copies.get(&(site.file, site.line, site.column)) {
                Some(&(function, _)) => Subject::Function(function),
                None => continue,
            },
        };
        sites.entry((subject, site.file)).or_default().push(site);
    }
    sites
        .into_iter()
        .filter_map(|((subject, file), mut found)| {
            let (path, written_in, compiled_into) = match subject {
                Subject::Function(holder) => {
                    let compiled_into = found
                        .iter()
                        .filter_map(|site| copies.get(&(site.file, site.line, site.column)))
                        .map(|&(_, count)| count)
                        .max()
                        .unwrap_or(1);
                    (path_to(&reached, holder)?, None, compiled_into)
                }
                Subject::Macro(name) => {
                    let mut holders: Vec<ItemId> =
                        found.iter().filter_map(|site| site.holder).collect();
                    holders.sort_unstable();
                    holders.dedup();
                    let holder_count = holders.len();
                    let paths: Vec<Vec<ItemId>> = holders
                        .into_iter()
                        .filter_map(|holder| path_to(&reached, holder))
                        .collect();
                    let by_hand = |path: &Vec<ItemId>| {
                        path.last()
                            .is_some_and(|&holder| !in_generated_file(program, holder))
                    };
                    let shortest = |hand_only: bool| {
                        paths
                            .iter()
                            .filter(|path| !hand_only || by_hand(path))
                            .min_by_key(|path| (path.len(), path.last().copied()))
                    };
                    let path = shortest(true).or_else(|| shortest(false))?.clone();
                    (path, Some((name, holder_count)), 1)
                }
            };
            found.sort_by(|a, b| (a.line, a.column, &a.call).cmp(&(b.line, b.column, &b.call)));
            found.dedup_by(|a, b| (a.line, a.column, &a.call) == (b.line, b.column, &b.call));
            report(
                program,
                &locks,
                file,
                &path,
                &found,
                written_in,
                compiled_into,
            )
        })
        .collect()
}

/// One place of the source can be compiled into many functions: a macro that writes the
/// code it is given once per tuple arity, or a file that two modules include. For every place
/// outside a workspace macro, the function its finding goes to, the one closest to the public
/// API, and the number of reached functions that the place is compiled into.
fn one_function_per_place(
    reached: &HashMap<ItemId, Option<ItemId>>,
    kept: &[&PanicSite],
) -> HashMap<(FileId, u32, u32), (ItemId, usize)> {
    let mut holders: HashMap<(FileId, u32, u32), Vec<ItemId>> = HashMap::new();
    for site in kept {
        if let Some(holder) = site.holder
            && site.macro_body.is_none()
            && reached.contains_key(&holder)
        {
            holders
                .entry((site.file, site.line, site.column))
                .or_default()
                .push(holder);
        }
    }
    holders
        .into_iter()
        .filter_map(|(place, mut holders)| {
            holders.sort_unstable();
            holders.dedup();
            let closest = holders.iter().copied().min_by_key(|&holder| {
                (
                    path_to(reached, holder).map_or(usize::MAX, |p| p.len()),
                    holder,
                )
            })?;
            Some((place, (closest, holders.len())))
        })
        .collect()
}

fn in_generated_file(program: &Program, id: ItemId) -> bool {
    program
        .item(id)
        .and_then(|item| item.file)
        .and_then(|file| program.file(file))
        .is_some_and(|file| file.generated)
}

/// For every function reached from a function a library exports, the function it was reached
/// from (`None` for an exported one): one breadth-first search from all of them at once, so
/// each path is a shortest one.
fn reach_from_public_api(
    program: &Program,
    callees: &HashMap<ItemId, Vec<ItemId>>,
) -> HashMap<ItemId, Option<ItemId>> {
    let mut reached: HashMap<ItemId, Option<ItemId>> = HashMap::new();
    let mut queue: VecDeque<ItemId> = VecDeque::new();
    for (id, item) in program.iter_items() {
        let skip_package = program.tree.package_of(item.owner).is_some_and(|package| {
            program.dev_only_packages.contains(&package)
                || program.build_only_packages.contains(&package)
        });
        if item.in_lib
            && item.flags.contains(ItemFlags::EXPORTED)
            && !item.flags.contains(ItemFlags::DOC_HIDDEN)
            && !skip_package
            && is_production_fn(program, id)
        {
            reached.insert(id, None);
            queue.push_back(id);
        }
    }
    while let Some(current) = queue.pop_front() {
        for &next in callees.get(&current).into_iter().flatten() {
            if let Entry::Vacant(slot) = reached.entry(next) {
                slot.insert(Some(current));
                queue.push_back(next);
            }
        }
    }
    reached
}

/// The reached functions that some reached function calls without saying that it never returns.
/// `pub fn exists(&self) -> ! { unimplemented!() }` tells its callers about its panic, and so
/// does a `-> !` function that only forwards to it, unless one of these calls that one.
fn called_unannounced(
    program: &Program,
    reached: &HashMap<ItemId, Option<ItemId>>,
    callees: &HashMap<ItemId, Vec<ItemId>>,
) -> HashSet<ItemId> {
    let announced: HashSet<ItemId> = program
        .forwarders
        .iter()
        .filter(|forwarder| forwarder.never_returns)
        .map(|forwarder| forwarder.item)
        .collect();
    let mut pending: Vec<ItemId> = reached
        .keys()
        .copied()
        .filter(|function| !announced.contains(function))
        .collect();
    let mut called = HashSet::new();
    while let Some(caller) = pending.pop() {
        for &target in callees.get(&caller).into_iter().flatten() {
            if target != caller && called.insert(target) && announced.contains(&target) {
                pending.push(target);
            }
        }
    }
    called
}

/// The call path from an exported function to `target`, exported function first.
fn path_to(reached: &HashMap<ItemId, Option<ItemId>>, target: ItemId) -> Option<Vec<ItemId>> {
    let mut path = vec![target];
    let mut cursor = *reached.get(&target)?;
    while let Some(previous) = cursor {
        path.push(previous);
        cursor = reached.get(&previous).copied().flatten();
    }
    path.reverse();
    Some(path)
}

fn report(
    program: &Program,
    locks: &Locks,
    file: FileId,
    path: &[ItemId],
    found: &[&PanicSite],
    written_in: Option<(&str, usize)>,
    compiled_into: usize,
) -> Option<Diagnostic> {
    let names = path
        .iter()
        .map(|&id| item_display(program, id))
        .collect::<Option<Vec<String>>>()?;
    let holder = names.last()?.clone();
    let root = names.first()?;
    let sites = found
        .iter()
        .map(|site| Site {
            line: site.line,
            column: site.column,
            end: site.end,
            label: site.call.as_str(),
            here: if site.const_input {
                format!(
                    "`{}` {}; its input is constant and only `const fn`s compute it",
                    site.call,
                    when_it_panics(site)
                )
            } else {
                format!("`{}` {}", site.call, when_it_panics(site))
            },
        })
        .collect();
    let mut summary = summarize_sites(&program.file(file)?.path, sites, "more panic");
    let call_path = format!("call path: {}", names.join(" -> "));
    let (key, subject, message) = if let Some((name, callers)) = written_in {
        summary.notes = std::iter::once(call_path).chain(summary.notes).collect();
        let reach = if names.len() > 1 {
            format!("the public `{root}` reaches the one in `{holder}`")
        } else {
            format!("one of them is the public `{root}`")
        };
        let message = format!(
            "`{name}` writes code with a panic the compiler does not rule out ({}) into {}, and {reach}",
            summary.labels,
            counted(callers, "function")
        );
        (name.to_owned(), name.to_owned(), message)
    } else if names.len() > 1 {
        summary.notes = std::iter::once(call_path).chain(summary.notes).collect();
        let message = format!(
            "`{holder}` has a panic the compiler does not rule out ({}), and the public `{root}` reaches it",
            summary.labels
        );
        (holder.clone(), holder, message)
    } else {
        let message = format!(
            "the public `{root}` has a panic the compiler does not rule out: {}",
            summary.labels
        );
        (holder.clone(), holder, message)
    };
    if compiled_into > 1 {
        summary.notes.push(format!(
            "this code is written once and compiled into {} that the public API reaches; this finding stands for all of them",
            counted(compiled_into, "function")
        ));
    }
    let analysed = lock_analysis(program, locks, found);
    let mut evidence = summary.notes;
    evidence.extend(analysed.evidence);
    let declarations = match written_in {
        Some(_) => Vec::new(),
        None => path
            .last()
            .map_or_else(Vec::new, |&holder| index_impls(program, holder)),
    };
    Some(Diagnostic {
        edits: Vec::new(),
        lint: Lint::PanicReachableFromPub,
        key,
        message,
        location: summary.location,
        evidence,
        fix: fix(&subject, root, found, analysed.fix.as_deref()),
        legit_if: legit_in_index(
            legit(Lint::PanicReachableFromPub, &legit_if(root, found)),
            &declarations,
        ),
        declarations,
    })
}

/// The `impl Index<..> for T` blocks that a panic in `holder` belongs to: the block of `index`
/// or `index_mut` itself, then for `index_mut` the `Index` block of the same type and index.
fn index_impls(program: &Program, holder: ItemId) -> Vec<Location> {
    let Some(method) = program.item(holder) else {
        return Vec::new();
    };
    let Some((block, name)) = method.name.rsplit_once("::") else {
        return Vec::new();
    };
    let mut blocks = vec![block.to_owned()];
    match name {
        "index" if block.contains(" as Index<") => {}
        "index_mut" if block.contains(" as IndexMut<") => {
            blocks.push(block.replacen(" as IndexMut<", " as Index<", 1));
        }
        _ => return Vec::new(),
    }
    // The impls of one type can be in several modules; one for a type of outside code has no
    // parent to go by.
    blocks
        .iter()
        .flat_map(|block| {
            program.iter_items().filter(move |(_, item)| {
                item.kind == ItemKind::Impl
                    && item.name == *block
                    && item.parent == method.parent
                    && (item.parent.is_some() || item.owner == method.owner)
            })
        })
        .filter_map(|(id, _)| item_location(program, id))
        .collect()
}

/// `legit_if` with the other place its comment can go: on the `impl Index`, the last of
/// `impls`, where it covers `index` and `index_mut`.
fn legit_in_index(legit_if: String, impls: &[Location]) -> String {
    match impls.last() {
        Some(at) => format!(
            "{legit_if} here, or once for `index` and `index_mut` on the `impl Index` at {}",
            clickable(at)
        ),
        None => legit_if,
    }
}

const LOCK_FIX: &str = "a poisoned lock means that another holder panicked while it held the lock; make the code that runs under this lock unable to panic: check the input before you take the lock, let that code return an error instead of panicking, and send or notify after the guard drops; `expect` on the lock result can stay";

/// How to make an index or a panicking call impossible by the shape of the code, so the
/// compiler holds the bound.
const INDEX_FIX: &str = "make the index unnecessary: iterate or `zip` instead of counting, carry the item instead of its position, take a slice apart with `first`, `split_first`, `split_at_checked`, `chunk_by` or a slice pattern, take items out by what they are with `extract_if`, merge parallel lists into one list of structs, or index with a type that only valid positions construct (a `get` that skips an index that cannot miss hides a bug instead of fixing it)";

/// How to make an `unwrap`, an assertion or an `unreachable!` impossible by a type.
const TYPE_FIX: &str = "let a type carry what the code knows: `match` or `let else` on the value instead of unwrapping it, an enum whose variants hold only what each state has instead of an `Option` that one state always fills, a type with only the reachable cases instead of an `unreachable!` arm";

/// How to avoid a `RefCell::borrow` / `borrow_mut` panic.
const REFCELL_FIX: &str = "keep the `RefCell` borrow out of reentrant calls (clone or extract the value and drop the guard first), use `Cell` for `Copy` data, pass the state explicitly, or handle a borrow conflict with `try_borrow` / `try_borrow_mut`";

/// How to avoid a `Duration::from_secs_f32` / `from_secs_f64` panic.
const DURATION_FIX: &str = "use `Duration::try_from_secs_f32` / `Duration::try_from_secs_f64` and propagate the error, or build the duration from integer units (`from_millis`, `from_secs`)";

/// How to hold an item that a collection always has without an `Option`.
const END_FIX: &str = "a collection that always holds an item says so in its type: keep that item outside the list (`struct NonEmpty<T> { first: T, rest: Vec<T> }`), so the first or the last item needs no `Option`, or take the list apart where the code knows that it is not empty (`split_first`, `split_last`, a slice pattern such as `[first, ..]`, a `fold` that starts from the first item)";

/// How to search a range without an end without an `Option`.
const ENDLESS_FIX: &str = "a search over a range without an end always finds an item, but its type is still an `Option`: write it as a `loop` that counts and `break`s with the value, which has the type of the value";

/// How to turn a table that must hold every case into code the compiler checks.
const TABLE_FIX: &str = "a table that must have a row for every case is a `match`: make the key an enum and write the table as a `match` over it (a `const fn` where constants need it), so a missing case stops the build instead of the program";

/// How to let the compiler find a row that constants alone pick.
const CONST_TABLE_FIX: &str = "the table and the row the search picks are both constants, so the compiler can find the row: give the row its own `const` and build the table from it, or find it in a `const` item with a `const fn` that loops over the table (`while i < TABLE.len()`), so a missing row stops the build instead of the program";

/// How to keep what a search found instead of searching again.
const SEARCH_FIX: &str = "carry what the code found from where it learned that the item is there (the item itself, or the index from `iter().enumerate()` or the first `position`) instead of searching again, or handle `None` where no earlier code found the item";

/// How to use the first lookup of a key instead of a second one.
const KEY_SEEN_FIX: &str = "use what the first call on the collection returned instead of a second lookup: `entry(key).or_insert(..)` gives the `&mut` to the value it put in, `if let Some(value) = map.get_mut(&key)` or `let Some(value) = .. else { .. }` replaces a `contains_key` check and the lookup after it, and `iter_mut` or `values_mut` give each value with its key";

/// How to handle a key that other code puts in.
const KEY_FIX: &str = "other code puts this key in, and nothing ties the two together: handle a missing key here (`let Some(value) = .. else { return .. }`, or show nothing the way the caller expects), or keep the value with what holds the key (in one struct, or pass the value instead of the key) so the two cannot drift apart";

/// How to hold the value of a lookup of `kind` without an `Option` to unwrap.
fn lookup_fix(kind: LookupKind) -> &'static str {
    match kind {
        LookupKind::End => END_FIX,
        LookupKind::Endless => ENDLESS_FIX,
        LookupKind::Table => TABLE_FIX,
        LookupKind::ConstTable => CONST_TABLE_FIX,
        LookupKind::Search => SEARCH_FIX,
        LookupKind::KeySeen => KEY_SEEN_FIX,
        LookupKind::Key => KEY_FIX,
    }
}

/// How to let the compiler compute a value that only `const fn`s build from constants.
const CONST_FIX: &str = "compute the constant input where the compiler checks it: move the expression into a named `const` item, which `cargo check` evaluates, or wrap it in `const { .. }`, which the build evaluates (`Option::unwrap` and `Option::expect` run there since Rust 1.83: `const { NonZeroUsize::new(20).unwrap() }`, and `NonZeroU32::MIN` is the one); a value that cannot be built then stops the build instead of the program";

/// What the analysis of the locks says about the poisoned-lock sites of a finding.
struct LockAnalysis {
    /// The advice for the locks, when a site is a poisoned lock.
    fix: Option<String>,
    /// One line about the locks the analysis looked at.
    evidence: Option<String>,
}

fn lock_analysis(program: &Program, locks: &Locks, found: &[&PanicSite]) -> LockAnalysis {
    let mut advice: BTreeMap<String, String> = BTreeMap::new();
    let mut undecided = false;
    let mut evidence: BTreeSet<String> = BTreeSet::new();
    for site in found.iter().filter(|site| site.kind == PanicKind::Poisoned) {
        if let Some(selected) = locks.selected(site) {
            undecided |= selected.row.is_undecided();
            advice.insert(selected.label.clone(), selected.row.fix());
            evidence.insert(selected.evidence());
        } else {
            let at = program
                .file(site.file)
                .map_or_else(String::new, |file| format!("{}:{}", file.path, site.line));
            let row = Row::Undecided {
                reason: format!(
                    "this site is `{}`, and korsai analyses the code under a guard only where `lock`, `read` or `write` returns it",
                    site.call
                ),
                at: at.clone(),
            };
            undecided = true;
            advice.insert(format!("`{}` at `{at}`", site.call), row.fix());
            evidence.insert(format!(
                "`{}` at `{at}`: no critical section analysed",
                site.call
            ));
        }
    }
    let distinct: BTreeSet<&String> = advice.values().collect();
    let mut fix = match (advice.len(), distinct.first()) {
        (0, _) => None,
        (_, Some(text)) if distinct.len() == 1 => Some((*text).clone()),
        _ => Some(
            advice
                .iter()
                .map(|(label, text)| format!("for {label}: {text}"))
                .collect::<Vec<_>>()
                .join("; "),
        ),
    };
    if undecided && let Some(text) = fix.as_mut() {
        text.push_str("; ");
        text.push_str(LOCK_FIX);
    }
    let evidence_lines: Vec<&str> = evidence.iter().map(String::as_str).collect();
    LockAnalysis {
        fix,
        evidence: (!evidence_lines.is_empty())
            .then(|| format!("lock analysis: {}", evidence_lines.join("; "))),
    }
}

fn fix(subject: &str, root: &str, found: &[&PanicSite], lock_fix: Option<&str>) -> String {
    let mut has_refcell = false;
    let mut has_duration = false;
    let mut has_index = false;
    let mut has_type = false;
    let mut has_poisoned = false;
    let mut has_const = false;
    let mut lookups: BTreeSet<LookupKind> = BTreeSet::new();
    for site in found {
        if site.const_input {
            has_const = true;
            continue;
        }
        if let Some(lookup) = &site.lookup {
            lookups.insert(lookup.kind);
            continue;
        }
        match site.kind {
            PanicKind::Indexing => has_index = true,
            PanicKind::Call => match classify_call_panic(&site.call) {
                CallPanic::RefCellBorrowMut | CallPanic::RefCellBorrow => has_refcell = true,
                CallPanic::DurationFromSecsFloat => has_duration = true,
                CallPanic::Other => has_index = true,
            },
            PanicKind::Unwrap | PanicKind::Assert | PanicKind::Macro => has_type = true,
            PanicKind::Poisoned => has_poisoned = true,
        }
    }
    let lookup_fixes: Vec<&str> = lookups.iter().map(|&kind| lookup_fix(kind)).collect();
    let can_fail = has_index
        || has_type
        || lookups.contains(&LookupKind::Search)
        || lookups.contains(&LookupKind::Key);
    let shapes: Vec<&str> = [(has_index, INDEX_FIX), (has_type, TYPE_FIX)]
        .into_iter()
        .filter_map(|(matched, text)| matched.then_some(text))
        .chain(lookup_fixes)
        .chain(
            [
                (has_refcell, REFCELL_FIX),
                (has_duration, DURATION_FIX),
                (has_const, CONST_FIX),
            ]
            .into_iter()
            .filter_map(|(matched, text)| matched.then_some(text)),
        )
        .collect();
    let lock_fix = lock_fix.unwrap_or(LOCK_FIX);
    if shapes.is_empty() {
        return if has_poisoned {
            lock_fix.to_owned()
        } else {
            format!(
                "in `{subject}`, return the failure as an `Option` or a `Result` and pass it up to `{root}` instead of panicking"
            )
        };
    }
    let general = if can_fail {
        format!(
            "in `{subject}`, {}; where real input can fail it, return the failure as an `Option` or a `Result` and pass it up to `{root}` (`get`, `checked_*`, `?`)",
            shapes.join("; ")
        )
    } else {
        format!("in `{subject}`, {}", shapes.join("; "))
    };
    if has_poisoned {
        format!("{general}; for the locks, {lock_fix}")
    } else {
        general
    }
}

fn legit_if(root: &str, found: &[&PanicSite]) -> String {
    if found.iter().all(|site| site.kind == PanicKind::Poisoned) {
        "a holder of this lock panics on purpose, and stopping is safer than a read of the broken data".to_owned()
    } else {
        format!(
            "no input of `{root}` can make it panic and no type of this code can carry why: a contract of another crate, or a constant that a function korsai does not know to depend only on its arguments parses at run time (list that function under `pure` in `[models.panics]`); a check elsewhere in the code is a reason to restructure, not to suppress"
        )
    }
}

fn is_ignored(site: &PanicSite, options: &PanicReachableOptions) -> bool {
    if options
        .allow
        .iter()
        .any(|&allowed| allow_matches(allowed, site))
    {
        return true;
    }
    site.error_type.as_deref().is_some_and(|actual| {
        options
            .ignore_error_types
            .iter()
            .any(|pattern| matches_error_type(pattern, actual))
    })
}

fn allow_matches(allowed: AllowPanic, site: &PanicSite) -> bool {
    match allowed {
        AllowPanic::Expect => site.expect_with_reason,
        AllowPanic::Poisoned => site.kind == PanicKind::Poisoned,
        AllowPanic::Assert => site.kind == PanicKind::Assert,
        AllowPanic::Unreachable => {
            site.kind == PanicKind::Macro && matches_macro_call(&site.call, "unreachable!")
        }
        AllowPanic::Panic => {
            site.kind == PanicKind::Macro && matches_macro_call(&site.call, "panic!")
        }
        AllowPanic::Indexing => site.kind == PanicKind::Indexing,
    }
}

fn matches_macro_call(call: &str, expected: &str) -> bool {
    call == expected
        || call
            .strip_prefix(expected)
            .is_some_and(|rest| rest.starts_with(" in "))
}

fn matches_error_type(pattern: &str, actual: &str) -> bool {
    let pattern = pattern.trim();
    let Some((actual_krate, actual_rest)) = actual.split_once("::") else {
        return false;
    };
    let (actual_mods, actual_name) = match actual_rest.rsplit_once("::") {
        Some((mods, name)) => (mods, name),
        None => ("", actual_rest),
    };
    if let Some(prefix) = pattern.strip_suffix("::*") {
        let (pat_krate, pat_mods) = match prefix.split_once("::") {
            Some((krate, mods)) => (krate, Some(mods)),
            None => (prefix, None),
        };
        return crate_matches(pat_krate, actual_krate)
            && pat_mods.is_none_or(|mods| is_subsequence(mods.split("::"), actual_mods));
    }
    let Some((pat_krate, pat_rest)) = pattern.split_once("::") else {
        return false;
    };
    let (pat_mods, pat_name) = match pat_rest.rsplit_once("::") {
        Some((mods, name)) => (Some(mods), name),
        None => (None, pat_rest),
    };
    crate_matches(pat_krate, actual_krate)
        && pat_name == actual_name
        && pat_mods.is_none_or(|mods| is_subsequence(mods.split("::"), actual_mods))
}

fn crate_matches(pattern_crate: &str, actual_crate: &str) -> bool {
    let norm = normalize_crate_name(pattern_crate);
    norm == actual_crate
        || (norm == "std" && matches!(actual_crate, "core" | "alloc"))
        || (actual_crate == "std" && matches!(norm.as_str(), "core" | "alloc"))
}

fn is_subsequence<'a>(needles: impl Iterator<Item = &'a str>, haystack: &str) -> bool {
    let mut hay = haystack.split("::").filter(|seg| !seg.is_empty());
    for needle in needles {
        if !hay.any(|seg| seg == needle) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::matches_error_type;

    #[test]
    fn error_type_matching_handles_reexports_and_std_aliases() {
        assert!(matches_error_type(
            "std::sync::PoisonError",
            "std::sync::poison::PoisonError"
        ));
        assert!(matches_error_type("std::fmt::Error", "core::fmt::Error"));
        assert!(matches_error_type(
            "std::string::FromUtf8Error",
            "alloc::string::FromUtf8Error"
        ));
        assert!(matches_error_type(
            "my-crate::MyErr",
            "my_crate::internal::MyErr"
        ));
        assert!(matches_error_type(
            "std::sync::*",
            "std::sync::poison::PoisonError"
        ));
        assert!(!matches_error_type(
            "std::sync::PoisonError",
            "std::io::Error"
        ));
        assert!(!matches_error_type("Error", "std::io::Error"));
    }

    #[test]
    fn non_index_panic_calls_get_targeted_evidence_and_fix() {
        use super::{fix, when_it_panics};
        use crate::facts::{FileId, PanicKind, PanicSite};

        let site = |call: &str| PanicSite {
            file: FileId::for_test(0),
            line: 1,
            column: 1,
            end: (1, 10),
            holder: None,
            kind: PanicKind::Call,
            call: call.to_owned(),
            error_type: None,
            expect_with_reason: false,
            const_input: false,
            lookup: None,
            closure: None,
            macro_body: None,
            declared: false,
        };

        let borrow = site("RefCell::borrow");
        assert!(when_it_panics(&borrow).contains("mutably borrowed"));
        let borrow_fix = fix("app::f", "app::pub_fn", &[&borrow], None);
        assert!(borrow_fix.contains("try_borrow"), "{borrow_fix}");
        assert!(!borrow_fix.contains("index"), "{borrow_fix}");

        let borrow_mut = site("RefCell::borrow_mut");
        assert!(when_it_panics(&borrow_mut).contains("already borrowed"));

        let dur = site("Duration::from_secs_f64");
        assert!(when_it_panics(&dur).contains("NaN"));
        let dur_fix = fix("app::f", "app::pub_fn", &[&dur], None);
        assert!(dur_fix.contains("try_from_secs_f64"), "{dur_fix}");
        assert!(!dur_fix.contains("index"), "{dur_fix}");

        let split = site("slice::split_at");
        assert_eq!(when_it_panics(&split), "panics on some arguments");
        let split_fix = fix("app::f", "app::pub_fn", &[&split], None);
        assert!(
            split_fix.contains("make the index unnecessary"),
            "{split_fix}"
        );
    }
}
