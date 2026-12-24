//! Findings of `repeated-logic` in words.

use std::collections::BTreeSet;

use super::Repeats;
use super::blocks::{Cluster, Place};
use super::dispatch::{Reach, value_for_self};
use super::duplicates::reach_note;
use super::existing::Repeat;
use super::families::Family;
use super::home::{Home, closest_for, in_one_target, packages};
use super::names::type_parts;
use super::params::{Need, Param};
use super::tree::{NodeIndex, ROOT, Tree};
use crate::facts::{Item, ItemId, NodeId, Program, Visibility};
use crate::lints::report::{
    HELD_IN_MIND, bare_name, clickable, counted, item_display, item_location, leaf_name, legit,
    listed, push_overflow,
};
use crate::lints::{Diagnostic, Lint, Location};
use crate::wire::CodeKind;

/// The parts of a finding that differ from one kind to another.
struct Finding<'t, 'a> {
    /// The functions with the repeated code.
    functions: Vec<&'t Tree<'a>>,
    key: String,
    location: Option<Location>,
    evidence: Vec<String>,
    /// What is said about the functions after their names.
    says: String,
    fix: String,
    legit: String,
}

impl Finding<'_, '_> {
    fn diagnostic(self, program: &Program) -> Diagnostic {
        let quoted: Vec<String> = self
            .functions
            .iter()
            .filter_map(|tree| name(program, tree))
            .collect();
        Diagnostic {
            edits: Vec::new(),
            // A suppression at any of the functions silences the finding.
            declarations: self
                .functions
                .iter()
                .filter_map(|tree| item_location(program, tree.item))
                .collect(),
            lint: Lint::RepeatedLogic,
            key: self.key,
            message: format!("{} {}", listed(&quoted), self.says),
            location: self.location,
            evidence: self.evidence,
            fix: self.fix,
            legit_if: legit(Lint::RepeatedLogic, &self.legit),
        }
    }
}

fn name(program: &Program, tree: &Tree<'_>) -> Option<String> {
    item_display(program, tree.item).map(|name| format!("`{name}`"))
}

/// The names of the functions, which a baseline knows the finding by.
fn key(program: &Program, functions: &[&Tree<'_>]) -> String {
    let names: BTreeSet<String> = functions
        .iter()
        .filter_map(|tree| item_display(program, tree.item))
        .collect();
    names.into_iter().collect::<Vec<_>>().join(",")
}

/// Where the code from `first` to `last` is: whole statements, or the function when the code
/// is all of it and has no statement around it.
fn location(
    program: &Program,
    tree: &Tree<'_>,
    first: NodeIndex,
    last: NodeIndex,
) -> Option<Location> {
    let function = item_location(program, tree.item)?;
    let extents = (tree.statement_extent(first), tree.statement_extent(last));
    let (Some((start, _)), Some((_, end))) = extents else {
        return Some(function);
    };
    Some(Location {
        line: start.0,
        column: start.1,
        end: Some(end),
        ..function
    })
}

/// Where a function with the code of `places` can go, which all of them call. None when every
/// package that they could share lacks something the code names.
fn home_text(program: &Program, places: &[Place<'_, '_>]) -> Option<String> {
    let items: Vec<ItemId> = places.iter().map(|place| place.tree.item).collect();
    // What only one of them names is a difference between them, not in the shared code.
    let needed = places
        .iter()
        .map(|place| packages_named(program, place))
        .reduce(|known, more| known.intersection(&more).copied().collect())
        .unwrap_or_default();
    Some(match closest_for(program, &items, &needed)? {
        Home::Type(owner) => format!("`{}`", bare_name(program, owner)?),
        Home::Module(module) => format!("`{}`", program.tree.display(module)),
        Home::Package(package) if packages(program, &items).contains(&package) => {
            format!("the crate `{}`", program.tree.display(package))
        }
        Home::Package(package) if needed.contains(&package) => format!(
            "a crate that all of their packages depend on, such as `{}`",
            program.tree.display(package)
        ),
        Home::Package(_) => "a crate that all of their packages depend on".to_owned(),
    })
}

/// The workspace packages whose items the code names, or has values of the types of.
fn packages_named(program: &Program, place: &Place<'_, '_>) -> BTreeSet<NodeId> {
    let tree = place.tree;
    let crates: BTreeSet<&str> = (place.first..tree.end(place.last))
        .filter(|&at| tree.kind(at) != CodeKind::Literal)
        .flat_map(|at| [tree.text(at), tree.ty_text(at)])
        .flat_map(type_parts)
        .filter_map(|part| part.split_once("::"))
        .map(|(krate, _)| krate)
        .collect();
    program
        .workspace_deps
        .iter()
        .flat_map(|(&package, deps)| std::iter::once(package).chain(deps.iter().copied()))
        .filter(|&package| crates.contains(program.tree.display(package).as_str()))
        .collect()
}

fn both_or_each(functions: usize) -> &'static str {
    if functions == 2 { "both" } else { "each" }
}

/// What the shared function takes for one difference.
fn takes(param: &Param) -> String {
    let both = match (param.a.as_str(), param.b.as_str()) {
        ("", only) | (only, "") => format!("`{only}`"),
        (a, b) => format!("`{a}` / `{b}`"),
    };
    let is_number = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    match param.need {
        Need::Value | Need::Computed if param.ty.is_empty() => format!("a value for {both}"),
        Need::Value | Need::Computed => format!("a `{}` for {both}", param.ty),
        Need::Type if is_number(&param.a) => format!("a const parameter for {both}"),
        Need::Struct => format!("one type for {both}"),
        Need::Type => format!("a type parameter for {both}"),
        Need::Arithmetic => format!("one type of number for {both}"),
        Need::Function => format!("a function or closure for {both}"),
        Need::Step | Need::Impossible => {
            format!("an `Option` or a closure for {both}, which one copy lacks")
        }
    }
}

fn all_taken(params: &[Param]) -> String {
    const LISTED: usize = 3;
    if params.len() > LISTED {
        return format!(
            " with a parameter for each of the {} that differ",
            counted(params.len(), "place")
        );
    }
    let taken: Vec<String> = params.iter().map(takes).collect();
    match taken.split_last() {
        None => String::new(),
        Some((only, [])) => format!(" with {only}"),
        Some((last, before)) => format!(" with {} and {last}", before.join(", ")),
    }
}

/// What another copy has where the first has something else, as the end of a line about it.
fn differences(params: &[Param]) -> String {
    let mut parts: Vec<String> = params
        .iter()
        .take(HELD_IN_MIND)
        .map(|param| match (param.a.as_str(), param.b.as_str()) {
            ("", b) => format!("`{b}` on top"),
            (a, "") => format!("nothing for `{a}`"),
            (a, b) => format!("`{b}` for `{a}`"),
        })
        .collect();
    if let Some(more) = params
        .len()
        .checked_sub(HELD_IN_MIND)
        .filter(|&more| more > 0)
    {
        parts.push(format!("and {more} more"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" has {}", parts.join(", "))
    }
}

pub fn of_family(program: &Program, family: &Family<'_, '_>) -> Option<Diagnostic> {
    let functions = family.trees();
    let center = family.center;
    let places: Vec<Place<'_, '_>> = functions
        .iter()
        .map(|&tree| Place {
            tree,
            first: ROOT,
            last: ROOT,
        })
        .collect();
    let mut evidence = vec![format!(
        "here: {}, {} of its {} expressions are in each of the others",
        name(program, center)?,
        family.shared,
        center.size(ROOT)
    )];
    for member in family.others.iter().take(HELD_IN_MIND) {
        evidence.push(format!(
            "{}: {}{}",
            clickable(&item_location(program, member.tree.item)?),
            name(program, member.tree)?,
            differences(&member.differences)
        ));
    }
    push_overflow(&mut evidence, family.others.len(), "more function");
    let but_for = if family.params.is_empty() {
        "the order of statements or operands, or the signature".to_owned()
    } else {
        counted(family.params.len(), "place")
    };
    let finding = Finding {
        key: key(program, &functions),
        location: item_location(program, center.item),
        evidence,
        says: format!("are the same code but for {but_for}"),
        fix: format!(
            "write the code once, as a function in {}{}, and call it from {}",
            home_text(program, &places)?,
            all_taken(&family.params),
            both_or_each(functions.len())
        ),
        legit: "the functions are alike by chance and each will change for reasons of its own"
            .to_owned(),
        functions,
    };
    Some(finding.diagnostic(program))
}

pub fn of_repeats(program: &Program, repeats: &Repeats<'_, '_>) -> Option<Diagnostic> {
    let helper = repeats.helper;
    let ((host, repeat), more) = repeats.hosts.split_first()?;
    let functions: Vec<&Tree<'_>> = repeats.hosts.iter().map(|&(host, _)| host).collect();
    let item = program.item(helper.item)?;
    let callee = name(program, helper)?;
    let mut evidence = vec![format!(
        "here: {} that `{}` has",
        counted(repeat.shared.size as usize, "expression"),
        leaf_name(&item.name)
    )];
    for (host, repeat) in more.iter().take(HELD_IN_MIND) {
        let place = location(program, host, repeat.first, repeat.last)?;
        evidence.push(format!(
            "{}: the same in {}",
            clickable(&place),
            name(program, host)?
        ));
    }
    push_overflow(&mut evidence, more.len(), "more place");
    evidence.push(format!(
        "{}: {callee}",
        clickable(&item_location(program, helper.item)?)
    ));
    let fix = match repeats.reach {
        Reach::Default => {
            let quoted: Vec<String> = functions
                .iter()
                .filter_map(|tree| name(program, tree))
                .collect();
            format!(
                "delete {}: the default method of the trait does the same",
                listed(&quoted)
            )
        }
        Reach::Apart => {
            let hosts = (repeats.hosts.iter()).map(|&(tree, ref repeat)| Place {
                tree,
                first: repeat.first,
                last: repeat.last,
            });
            let body = Place {
                tree: helper,
                first: helper.body(),
                last: helper.body(),
            };
            let places: Vec<Place<'_, '_>> = hosts.chain([body]).collect();
            format!(
                "write the code once, as a function in {}, and call it from {}: `{}` asks for more than the code needs",
                home_text(program, &places)?,
                both_or_each(places.len()),
                leaf_name(&item.name)
            )
        }
        reach => {
            let through = match reach {
                Reach::Through(owner) => Some(bare_name(program, owner)?),
                _ => None,
            };
            let unused_self = program
                .item(host.item)
                .and_then(|host| value_for_self(program, host, item));
            let call = call_text(item, helper, repeat, through, unused_self)
                .unwrap_or_else(|| callee.clone());
            format!(
                "call {call}{}",
                first_steps(program, helper, item, &functions)
            )
        }
    };
    let write = if functions.len() == 1 {
        "writes"
    } else {
        "write"
    };
    let finding = Finding {
        key: format!(
            "{}<-{}",
            item_display(program, helper.item)?,
            key(program, &functions)
        ),
        location: location(program, host, repeat.first, repeat.last),
        evidence,
        says: format!("{write} out what {callee} already does"),
        fix,
        legit: format!(
            "the code does the same as {callee} by chance and the two must be able to change apart"
        ),
        functions,
    };
    Some(finding.diagnostic(program))
}

/// The call that replaces the code: `` `list.first_free(limit)` ``. None when a parameter is a
/// pattern or the facts do not have the code of an argument. A method that another one hides goes
/// `through` its trait.
fn call_text(
    item: &Item,
    helper: &Tree<'_>,
    repeat: &Repeat<'_>,
    through: Option<&str>,
    unused_self: Option<&str>,
) -> Option<String> {
    let mut receiver = None;
    let mut codes = Vec::new();
    for param in helper.params() {
        let local = helper.local(helper.only_kid(param)?)?;
        let is_self = helper.local_name(local) == "self";
        let argument = repeat
            .arguments
            .iter()
            .find(|argument| argument.param == local)
            .map_or_else(
                || unused_self.filter(|_| is_self),
                |argument| argument.code.as_deref(),
            )?;
        if is_self && through.is_none() {
            receiver = Some(argument);
        } else {
            codes.push(argument);
        }
    }
    let codes = codes.join(", ");
    let end = if helper.is_async() { ").await" } else { ")" };
    Some(match receiver {
        Some(receiver) if receiver.starts_with(['*', '&']) => {
            format!("`({receiver}).{}({codes}{end}`", leaf_name(&item.name))
        }
        Some(receiver) => format!("`{receiver}.{}({codes}{end}`", leaf_name(&item.name)),
        None => match through {
            Some(owner) => format!("`{owner}::{}({codes}{end}`", leaf_name(&item.name)),
            None => format!("`{}({codes}{end}`", item.name),
        },
    })
}

/// What it takes before the hosts can make the call.
fn first_steps(program: &Program, helper: &Tree<'_>, item: &Item, hosts: &[&Tree<'_>]) -> String {
    let abroad: Vec<ItemId> = hosts
        .iter()
        .map(|host| host.item)
        .filter(|&host| !in_one_target(program, host, helper.item))
        .collect();
    let from_abroad = if abroad.is_empty() {
        String::new()
    } else {
        reach_note(program, helper.item, &abroad)
    };
    // A trait's own method is there for every type that has the trait.
    let in_trait = item
        .parent
        .is_some_and(|parent| program.trait_ids.contains(&parent));
    let has_bounds = !in_trait
        && helper.bounds().iter().any(|bound| {
            !["Sized", "MetaSized", "PointeeSized"]
                .iter()
                .any(|name| bound.starts_with(&format!("bound core::marker::{name}<")))
        });
    if !from_abroad.is_empty() {
        from_abroad
    } else if is_hidden(program, item, hosts) {
        " (make it visible there first)".to_owned()
    } else if has_bounds && hosts.iter().any(|host| host.bounds().is_empty()) {
        " (the types have to meet its bounds)".to_owned()
    } else {
        String::new()
    }
}

/// Whether one of the hosts cannot name `helper` as it is.
fn is_hidden(program: &Program, helper: &Item, hosts: &[&Tree<'_>]) -> bool {
    let outside = |module| {
        hosts.iter().any(|host| {
            program
                .item(host.item)
                .is_some_and(|host| !program.tree.is_within(host.owner, module))
        })
    };
    match helper.visibility {
        Visibility::Public => false,
        Visibility::Crate => program.tree.package_of(helper.owner).is_some_and(outside),
        Visibility::Restricted => helper.vis_scope.is_some_and(outside),
        Visibility::Private => outside(helper.owner),
    }
}

pub fn of_block(program: &Program, cluster: &Cluster<'_, '_>) -> Option<Diagnostic> {
    let run = &cluster.best;
    let mut functions: Vec<&Tree<'_>> = cluster.places.iter().map(|place| place.tree).collect();
    functions.dedup();
    let at = |place: &Place<'_, '_>| location(program, place.tree, place.first, place.last);
    let mut evidence = vec![
        format!(
            "here: {} of {}, {}",
            counted(run.length, "statement"),
            name(program, run.a.tree)?,
            counted(run.shared.size as usize, "expression")
        ),
        format!(
            "{}: {}{}",
            clickable(&at(&run.b)?),
            name(program, run.b.tree)?,
            differences(&run.params)
        ),
    ];
    for other in cluster.others.iter().take(HELD_IN_MIND) {
        let mut how_much = String::new();
        // It has a part of the block only.
        if other.shared.size * 5 < run.shared.size * 4 {
            how_much = format!(", {}", counted(other.shared.size as usize, "expression"));
            if !other.params.is_empty() {
                how_much.push(',');
            }
        }
        evidence.push(format!(
            "{}: {}{how_much}{}",
            clickable(&at(&other.b)?),
            name(program, other.b.tree)?,
            differences(&other.params)
        ));
    }
    push_overflow(&mut evidence, cluster.others.len(), "more place");
    if cluster.more > 0 {
        evidence.push(format!(
            "they share {} too",
            counted(cluster.more, "smaller block")
        ));
    }
    let (ours, theirs): (Vec<String>, Vec<String>) = (run.shared.locals.iter())
        .map(|&(a, b)| (run.a.tree.local_name(a), run.b.tree.local_name(b)))
        .map(|(a, b)| (format!("`{a}`"), format!("`{b}`")))
        .unzip();
    // One local of this copy can be two of the other.
    let is_told_apart = ours.iter().collect::<BTreeSet<_>>().len() == ours.len();
    let inputs = if is_told_apart { ours } else { theirs };
    let mut does = Vec::new();
    if !inputs.is_empty() {
        does.push(format!("takes {}", inputs.join(", ")));
    }
    does.extend(run.outputs.first().map(|name| format!("returns `{name}`")));
    if run.fails {
        let how = if run.a.tree.gives_nothing() {
            "says whether to return early"
        } else {
            "passes the early return on as an `Option` or a `Result`"
        };
        does.push(how.to_owned());
    }
    let does = match does.split_last() {
        None => String::new(),
        Some((only, [])) => format!(" that {only}"),
        Some((last, before)) => format!(" that {} and {last}", before.join(", ")),
    };
    let finding = Finding {
        key: key(program, &functions),
        location: at(&run.a),
        evidence,
        says: "share a block of code".to_owned(),
        fix: format!(
            "extract the block into a function in {}{does}{}, and call it from {}",
            home_text(program, &cluster.places)?,
            all_taken(&cluster.params),
            both_or_each(functions.len())
        ),
        legit: "the blocks are alike by chance and each will change for reasons of its own"
            .to_owned(),
        functions,
    };
    Some(finding.diagnostic(program))
}
