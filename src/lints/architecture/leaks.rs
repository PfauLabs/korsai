use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::facts::{ItemFlags, ItemId, ItemKind, NodeId, Program, Visibility, Wrapper};
use crate::graph::{Graph, ThingId, Use};
use crate::lints::report::{
    HELD_IN_MIND, bare_name, clickable, counted, item_display, item_location, legit, listed,
    push_overflow,
};
use crate::lints::{Diagnostic, Lint, Location};

pub fn check(program: &Program, graph: &Graph) -> Vec<Diagnostic> {
    let mut fields_by_type: BTreeMap<ItemId, (ThingId, Vec<ItemId>)> = BTreeMap::new();
    for (id, item) in program.iter_items() {
        if item.kind != ItemKind::Field
            || program.field(id).holds_nothing()
            || program.dev_only_gate(id).is_some()
            || item
                .file
                .and_then(|file| program.file(file))
                .is_some_and(|file| file.generated)
            || program
                .tree
                .package_of(item.owner)
                .is_some_and(|pkg| program.dev_only_packages.contains(&pkg))
        {
            continue;
        }
        let Some(owner_type) = item.parent.filter(|&parent| is_type(program, parent)) else {
            continue;
        };
        let Some(thing) = graph.thing_of(id) else {
            continue;
        };
        fields_by_type
            .entry(owner_type)
            .or_insert_with(|| (thing, Vec::new()))
            .1
            .push(id);
    }
    let mut outside: HashMap<ItemId, Vec<&Use>> = HashMap::new();
    let mut working: HashSet<ItemId> = HashSet::new();
    for usage in &graph.uses {
        let Some(field) = program.item(usage.item) else {
            continue;
        };
        if field.kind != ItemKind::Field {
            continue;
        }
        if let Some(reference) = program.references.get(usage.reference)
            && (reference
                .holder
                .is_some_and(|holder| program.dev_only_gate(holder).is_some())
                || program
                    .tree
                    .package_of(reference.from)
                    .is_some_and(|pkg| program.dev_only_packages.contains(&pkg)))
        {
            continue;
        }
        let Some(owner) = graph.thing_of(usage.item) else {
            continue;
        };
        let tangle = graph.tangle_of(owner);
        let insider = usage.user.is_some_and(|user| {
            user == owner || (tangle.is_some() && graph.tangle_of(user) == tangle)
        });
        if !insider {
            outside.entry(usage.item).or_default().push(usage);
        } else if usage.user == Some(owner)
            && works(program, usage)
            && let Some(declaring) = field.parent.filter(|&parent| is_type(program, parent))
        {
            working.insert(declaring);
        }
    }
    let mut diagnostics = Vec::new();
    for (owner_type, (thing, type_fields)) in fields_by_type {
        if program
            .item(owner_type)
            .is_none_or(|item| item.flags.contains(ItemFlags::CLI_DTO))
        {
            continue;
        }
        let kept = type_fields
            .iter()
            .any(|&field| !program.field(field).may_escape && !outside.contains_key(&field));
        if !kept || !working.contains(&owner_type) {
            continue;
        }
        let Some(owner_home) = graph.thing(thing).map(|thing| thing.home) else {
            continue;
        };
        for &field in &type_fields {
            let field_private = !program.field(field).may_escape;
            let uses: Vec<&Use> = outside
                .get(&field)
                .into_iter()
                .flatten()
                .copied()
                .filter(|usage| !is_benign_access(program, usage, field_private, owner_home))
                .collect();
            if uses.is_empty() {
                continue;
            }
            let others = others(program, field, &type_fields, &outside);
            diagnostics.extend(diagnostic(
                program, graph, owner_type, thing, field, &uses, &others,
            ));
        }
    }
    diagnostics
}

fn is_benign_access(
    program: &Program,
    usage: &Use,
    field_private: bool,
    owner_home: NodeId,
) -> bool {
    if usage.copies
        || in_generated_file(program, usage)
        || is_wrapper_adapter(program, usage)
        || is_read_only_accessor(program, usage)
    {
        return true;
    }
    field_private
        && usage.through.is_none()
        && program
            .references
            .get(usage.reference)
            .is_some_and(|r| r.from == owner_home)
}

/// Nobody moves generated code into a method by hand.
fn in_generated_file(program: &Program, usage: &Use) -> bool {
    program
        .references
        .get(usage.reference)
        .and_then(|reference| program.file(reference.file))
        .is_some_and(|file| file.generated)
}

fn is_wrapper_adapter(program: &Program, usage: &Use) -> bool {
    usage.through.is_some_and(|wrapper| {
        matches!(bare_name(program, wrapper), Some("get_mut" | "into_inner"))
    })
}

fn is_read_only_accessor(program: &Program, usage: &Use) -> bool {
    usage.through.is_some_and(|wrapper| {
        matches!(
            program.wrappers.get(&wrapper),
            Some(Wrapper::Accessor { to_read: true, .. })
        )
    })
}

/// Whether a call of `wrapper` only writes `field`: `fn rewind(&mut self, at: usize) { self.at = at }`.
fn is_setter(program: &Program, wrapper: ItemId, field: ItemId) -> bool {
    let mut at = wrapper;
    for _ in 0..256 {
        match program.wrappers.get(&at) {
            Some(Wrapper::Forwarder { target, .. }) => at = *target,
            Some(Wrapper::Accessor { stored, .. }) => return stored.contains(&field),
            None => return false,
        }
    }
    false
}

fn works(program: &Program, usage: &Use) -> bool {
    program
        .references
        .get(usage.reference)
        .and_then(|reference| reference.holder)
        .and_then(|holder| program.item(holder))
        .is_some_and(|holder| {
            holder.kind == ItemKind::Function && holder.flags.contains(ItemFlags::TAKES_SELF)
        })
}

fn others(
    program: &Program,
    field: ItemId,
    fields: &[ItemId],
    outside: &HashMap<ItemId, Vec<&Use>>,
) -> Vec<String> {
    let (mut known, mut kept) = (Vec::new(), Vec::new());
    for &other in fields.iter().filter(|&&other| other != field) {
        match outside.get(&other) {
            None if !program.field(other).may_escape => {
                kept.extend(bare_name(program, other).map(str::to_owned));
            }
            Some(uses) if uses.iter().any(|usage| !usage.copies) => {
                known.extend(bare_name(program, other).map(str::to_owned));
            }
            None | Some(_) => {}
        }
    }
    let mut others = Vec::new();
    if !known.is_empty() {
        others.push(format!("also known outside: {}", listed(&known)));
    }
    if !kept.is_empty() {
        others.push(format!("kept: {}", listed(&kept)));
    }
    others
}

fn is_type(program: &Program, id: ItemId) -> bool {
    program
        .item(id)
        .is_some_and(|item| item.kind == ItemKind::Type)
}

/// A place outside the type that uses the field; its file and line are the key.
struct Place {
    column: u32,
    from: String,
    through: Option<String>,
    /// `through` is a setter of the field.
    sets: bool,
}

type Places = BTreeMap<(String, u32), Place>;

/// The places of `uses`, one per line, and the modules they are in.
fn places(program: &Program, field: ItemId, uses: &[&Use]) -> (Places, BTreeSet<NodeId>) {
    let mut sites = Places::new();
    let mut modules = BTreeSet::new();
    for usage in uses {
        let Some(reference) = program.references.get(usage.reference) else {
            continue;
        };
        let from = match reference.holder {
            Some(holder) => item_display(program, holder),
            None => Some(program.tree.display(reference.from)),
        };
        let Some(from) = from else {
            continue;
        };
        let through = match usage.through {
            Some(wrapper) => {
                let Some(wrapper) = program.item(wrapper) else {
                    continue;
                };
                Some(wrapper.name.clone())
            }
            None => None,
        };
        let Some(file) = program.file(reference.file) else {
            continue;
        };
        // One place per line: the first reference on it gives the column.
        modules.insert(reference.from);
        sites
            .entry((file.path.clone(), reference.line))
            .or_insert_with(|| Place {
                column: reference.column,
                from,
                through,
                sets: usage
                    .through
                    .is_some_and(|wrapper| is_setter(program, wrapper, field)),
            });
    }
    (sites, modules)
}

/// One line for each place, up to the limit.
fn place_notes(sites: &Places) -> Vec<String> {
    // The first place is the finding's location, so it needs none of its own.
    let mut notes: Vec<String> = sites
        .iter()
        .take(HELD_IN_MIND)
        .enumerate()
        .map(|(index, ((file, line), place))| {
            let from = &place.from;
            let caller = match &place.through {
                Some(wrapper) => format!("`{from}`, through `{wrapper}`"),
                None => format!("`{from}`"),
            };
            let verb = if place.sets { "set" } else { "used" };
            if index == 0 {
                return format!("{verb} here by {caller}");
            }
            let at = Location::at(file.clone(), *line, place.column);
            format!("{}: {verb} by {caller}", clickable(&at))
        })
        .collect();
    push_overflow(&mut notes, sites.len(), "more place");
    notes
}

fn diagnostic(
    program: &Program,
    graph: &Graph,
    owner_type: ItemId,
    thing: ThingId,
    field: ItemId,
    uses: &[&Use],
    others: &[String],
) -> Option<Diagnostic> {
    let (sites, modules) = places(program, field, uses);
    let home = program.tree.display(graph.thing(thing)?.home);
    let type_name = &program.item(owner_type)?.name;
    let field_item = program.item(field)?;
    let field_name = &field_item.name;
    let field_private =
        !program.field(field).may_escape || field_item.visibility == Visibility::Private;
    let mut evidence = place_notes(&sites);
    evidence.extend(others.iter().cloned());
    let mut outsiders: Vec<String> = sites
        .values()
        .map(|place| format!("`{}`", place.from))
        .collect();
    outsiders.sort_unstable();
    outsiders.dedup();
    let mut wrappers: Vec<String> = sites
        .values()
        .filter_map(|place| place.through.as_ref().map(|wrapper| format!("`{wrapper}`")))
        .collect();
    wrappers.sort_unstable();
    wrappers.dedup();
    let only_set = !wrappers.is_empty() && sites.values().all(|place| place.sets);
    let known = if only_set {
        format!(
            "is set from outside `{type_name}` through {}",
            listed(&wrappers)
        )
    } else {
        format!("is known outside `{type_name}`")
    };
    let fix = if field_private && only_set {
        format!(
            "replace the setter {} of `{field_name}` with methods of `{type_name}` that do what {} set it for",
            listed(&wrappers),
            listed(&outsiders)
        )
    } else {
        fix_message(field_private, field_name, type_name, &wrappers, &outsiders)
    };
    let declaration = item_location(program, field);
    let mut legit_if = legit(
        Lint::FieldLeak,
        &format!(
            "`{type_name}` is plain data with no invariant tying `{field_name}` to its other fields"
        ),
    );
    if let Some(at) = &declaration {
        legit_if = format!("{legit_if} to the field at {}", clickable(at));
    }
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: declaration.into_iter().collect(),
        lint: Lint::FieldLeak,
        key: format!("{home}::{field_name}"),
        message: format!(
            "`{field_name}` {known}: {} in {}",
            counted(sites.len(), "place"),
            counted(modules.len(), "module")
        ),
        location: sites
            .first_key_value()
            .map(|((file, line), place)| Location::at(file.clone(), *line, place.column)),
        evidence,
        fix,
        legit_if,
    })
}

fn fix_message(
    field_private: bool,
    field_name: &str,
    type_name: &str,
    accessors: &[String],
    outsiders: &[String],
) -> String {
    if !field_private {
        return format!(
            "make `{field_name}` private and move the code in {} that uses it into methods of `{type_name}`",
            listed(outsiders)
        );
    }
    if accessors.is_empty() {
        format!(
            "keep `{field_name}` private to `{type_name}` and move the code in {} that uses it into methods of `{type_name}`",
            listed(outsiders)
        )
    } else {
        format!(
            "remove or narrow the accessor {} exposing `{field_name}` and move the code in {} that uses it into methods of `{type_name}`",
            listed(accessors),
            listed(outsiders)
        )
    }
}
