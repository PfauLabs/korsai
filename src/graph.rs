use crate::facts::{ItemId, ItemKind, NodeId, Program, RefFlags, Reference, Wrapper};

pub struct Graph {
    things: Vec<Thing>,
    thing_of: Vec<Option<ThingId>>,
    pub uses: Vec<Use>,
    pub tangles: Vec<Vec<ThingId>>,
    tangle_of: Vec<Option<TangleId>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThingId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TangleId(u32);

#[derive(Debug)]
pub struct Thing {
    pub item: ItemId,
    pub home: NodeId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Use {
    pub reference: usize,
    pub user: Option<ThingId>,
    pub item: ItemId,
    pub through: Option<ItemId>,
    pub copies: bool,
}

impl Graph {
    pub fn new(program: &Program) -> Self {
        let (things, thing_of) = things(program);
        let uses = uses(program, &thing_of);
        let mut knows: Vec<Vec<usize>> = vec![Vec::new(); things.len()];
        for usage in &uses {
            if program
                .item(usage.item)
                .is_none_or(|item| item.kind == ItemKind::Type)
            {
                continue;
            }
            if let (Some(user), Some(used)) = (usage.user, thing_in(&thing_of, usage.item))
                && user != used
                && let Some(known) = knows.get_mut(user.index())
            {
                known.push(used.index());
            }
        }
        for known in &mut knows {
            known.sort_unstable();
            known.dedup();
        }
        let tangles: Vec<Vec<ThingId>> = circles(&knows)
            .into_iter()
            .map(|members| members.into_iter().map(ThingId::new).collect())
            .collect();
        let mut tangle_of = vec![None; things.len()];
        for (index, members) in tangles.iter().enumerate() {
            for member in members {
                if let Some(slot) = tangle_of.get_mut(member.index()) {
                    *slot = Some(TangleId::new(index));
                }
            }
        }
        Self {
            things,
            thing_of,
            uses,
            tangles,
            tangle_of,
        }
    }

    pub fn thing(&self, id: ThingId) -> Option<&Thing> {
        self.things.get(id.index())
    }

    pub fn thing_of(&self, item: ItemId) -> Option<ThingId> {
        thing_in(&self.thing_of, item)
    }

    pub fn tangle_of(&self, thing: ThingId) -> Option<TangleId> {
        self.tangle_of.get(thing.index()).copied().flatten()
    }
}

fn things(program: &Program) -> (Vec<Thing>, Vec<Option<ThingId>>) {
    let mut things = Vec::new();
    let mut of_root: Vec<Option<ThingId>> = vec![None; program.items.len()];
    let mut thing_of = vec![None; program.items.len()];
    for ((id, part_item), part) in program.iter_items().zip(&mut thing_of) {
        let mut root = id;
        for _ in 0..64 {
            match program.item(root).and_then(|item| item.parent) {
                Some(parent) => root = parent,
                None => break,
            }
        }
        let Some(item) = program.item(root) else {
            continue;
        };
        let is_thing = matches!(
            item.kind,
            ItemKind::Type | ItemKind::Function | ItemKind::Constant
        );
        if !is_thing || part_item.in_test_scope() || item.in_test_scope() {
            continue;
        }
        let Some(slot) = of_root.get_mut(root.index()) else {
            continue;
        };
        let thing = *slot.get_or_insert_with(|| {
            things.push(Thing {
                item: root,
                home: item.owner,
            });
            ThingId::new(things.len() - 1)
        });
        *part = Some(thing);
    }
    (things, thing_of)
}

fn uses(program: &Program, thing_of: &[Option<ThingId>]) -> Vec<Use> {
    let is_wrapper = |id: ItemId| program.wrappers.contains_key(&id);
    let mut uses = Vec::new();
    for (index, reference) in program.references.iter().enumerate() {
        if reference
            .flags
            .intersects(RefFlags::TEST | RefFlags::FOREIGN_MACRO)
            || reference.holder.is_some_and(is_wrapper)
        {
            continue;
        }
        let from = reference
            .holder
            .and_then(|holder| thing_in(thing_of, holder));
        if is_wrapper(reference.item) {
            push_behind(program, thing_of, index, from, reference, &mut uses);
        } else if thing_in(thing_of, reference.item).is_some() {
            uses.push(Use {
                reference: index,
                user: from,
                item: reference.item,
                through: None,
                copies: reference.copies,
            });
        }
    }
    uses
}

fn thing_in(thing_of: &[Option<ThingId>], item: ItemId) -> Option<ThingId> {
    thing_of.get(item.index()).copied().flatten()
}

fn push_behind(
    program: &Program,
    thing_of: &[Option<ThingId>],
    reference_index: usize,
    user: Option<ThingId>,
    reference: &Reference,
    out: &mut Vec<Use>,
) {
    let through = Some(reference.item);
    let mut emit = |item: ItemId, copies: bool| {
        if thing_in(thing_of, item).is_some() {
            out.push(Use {
                reference: reference_index,
                user,
                item,
                through,
                copies,
            });
        }
    };
    let mut at = reference.item;
    for _ in 0..256 {
        match program.wrappers.get(&at) {
            Some(Wrapper::Forwarder { target, fields }) => {
                for &field in fields {
                    emit(field, true);
                }
                at = *target;
            }
            Some(Wrapper::Accessor { lent, copied, .. }) => {
                for &field in lent {
                    emit(field, reference.copies);
                }
                for &field in copied {
                    emit(field, true);
                }
                return;
            }
            None => break,
        }
    }
    let direct = at == reference.item;
    emit(at, direct && reference.copies);
}

pub fn circles(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut visits: Vec<Option<Visit>> = vec![None; edges.len()];
    let mut stack = Vec::new();
    let mut next = 0;
    let mut found = Vec::new();
    for start in 0..edges.len() {
        if !matches!(visits.get(start), Some(None)) {
            continue;
        }
        let mut work = vec![(start, 0)];
        enter(&mut visits, &mut stack, &mut next, start);
        while let Some(&mut (node, ref mut edge)) = work.last_mut() {
            if let Some(&to) = edges.get(node).and_then(|out| out.get(*edge)) {
                *edge += 1;
                match visits.get(to).copied().flatten() {
                    None => {
                        enter(&mut visits, &mut stack, &mut next, to);
                        work.push((to, 0));
                    }
                    Some(seen) if seen.on_stack => lower(&mut visits, node, seen.order),
                    Some(_) => {}
                }
                continue;
            }
            work.pop();
            let Some(visit) = visits.get(node).copied().flatten() else {
                continue;
            };
            if let Some(&(parent, _)) = work.last() {
                lower(&mut visits, parent, visit.low);
            }
            if visit.low == visit.order {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    if let Some(Some(seen)) = visits.get_mut(member) {
                        seen.on_stack = false;
                    }
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                if component.len() > 1 {
                    component.sort_unstable();
                    found.push(component);
                }
            }
        }
    }
    found.sort();
    found
}

/// Where the search of `circles` met a node, and the earliest node it reaches.
#[derive(Clone, Copy)]
struct Visit {
    order: usize,
    low: usize,
    on_stack: bool,
}

fn enter(visits: &mut [Option<Visit>], stack: &mut Vec<usize>, next: &mut usize, node: usize) {
    if let Some(slot) = visits.get_mut(node) {
        *slot = Some(Visit {
            order: *next,
            low: *next,
            on_stack: true,
        });
        *next += 1;
        stack.push(node);
    }
}

fn lower(visits: &mut [Option<Visit>], node: usize, reached: usize) {
    if let Some(Some(visit)) = visits.get_mut(node) {
        visit.low = visit.low.min(reached);
    }
}

impl ThingId {
    fn new(index: usize) -> Self {
        Self(u32::try_from(index).unwrap_or(u32::MAX))
    }

    fn index(self) -> usize {
        self.0 as usize
    }
}

impl TangleId {
    fn new(index: usize) -> Self {
        Self(u32::try_from(index).unwrap_or(u32::MAX))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}
