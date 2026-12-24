//! What a body does with a copy.

use std::collections::{BTreeSet, HashMap};

use rustc_abi::FieldIdx;
use rustc_middle::mir::visit::{MutatingUseContext, NonMutatingUseContext, PlaceContext, Visitor};
use rustc_middle::mir::{
    Body, Local, Location, Operand, Place, ProjectionElem, Rvalue, StatementKind,
};

/// Every place a body mentions, by local.
pub struct PlaceUses<'tcx> {
    by_local: HashMap<Local, Vec<PlaceUse<'tcx>>>,
}

#[derive(Clone, Copy)]
pub struct PlaceUse<'tcx> {
    pub place: Place<'tcx>,
    context: PlaceContext,
    pub location: Location,
}

pub struct Uses {
    /// The locals that hold the copy or a part moved out of it.
    pub locals: BTreeSet<Local>,
    /// Where the whole copy is borrowed.
    pub borrows: Vec<Location>,
    /// Calls that take the whole copy by value.
    pub passed: Vec<Location>,
    read: bool,
    /// Something changes the copy.
    changed: bool,
    /// How many times something takes the copy, or a part of it, by value.
    moves: usize,
    /// Something uses the copy as a whole.
    whole: bool,
    fields: BTreeSet<FieldIdx>,
}

impl PlaceUse<'_> {
    /// Whether the place is read, not assigned, dropped or named for debugging.
    pub fn reads(&self) -> bool {
        matches!(self.context, PlaceContext::NonMutatingUse(context)
            if context != NonMutatingUseContext::PlaceMention)
    }
}

impl Uses {
    pub fn only_read(&self) -> bool {
        self.read && !self.changed && self.moves == 0
    }

    /// The call that takes the copy by value, when that is all that happens to it.
    pub fn only_passed(&self) -> Option<Location> {
        match self.passed.as_slice() {
            &[call] if !self.read && !self.changed && self.moves == 1 => Some(call),
            _ => None,
        }
    }

    /// The field that everything done with the copy goes through.
    pub fn only_field(&self) -> Option<FieldIdx> {
        let mut fields = self.fields.iter();
        let only = *fields.next()?;
        (!self.whole && fields.next().is_none()).then_some(only)
    }
}

impl<'tcx> PlaceUses<'tcx> {
    pub fn new(body: &Body<'tcx>) -> Self {
        let mut uses = Self {
            by_local: HashMap::new(),
        };
        uses.visit_body(body);
        uses
    }

    pub fn of(&self, local: Local) -> &[PlaceUse<'tcx>] {
        self.by_local.get(&local).map_or(&[], Vec::as_slice)
    }

    fn assigned_once(&self, local: Local) -> bool {
        self.assignments(local) == 1
    }

    fn assignments(&self, local: Local) -> usize {
        self.of(local)
            .iter()
            .filter(|site| {
                site.place.projection.is_empty()
                    && matches!(
                        site.context,
                        PlaceContext::MutatingUse(
                            MutatingUseContext::Store
                                | MutatingUseContext::Call
                                | MutatingUseContext::AsmOutput
                                | MutatingUseContext::Yield
                        )
                    )
            })
            .count()
    }

    /// The parameter that `local` is, or that was moved into it.
    pub fn moved_from(&self, body: &Body<'tcx>, local: Local) -> Option<Local> {
        let is_param = |local: Local| (1..=body.arg_count).contains(&local.as_usize());
        if is_param(local) {
            return Some(local);
        }
        (1..=body.arg_count).map(Local::from_usize).find(|&param| {
            self.of(param)
                .iter()
                .any(|site| moved_into(body, site.location) == Some(local))
        })
    }

    /// Follows the copy in `start` through moves into other locals. `None` when one of them
    /// holds other values too.
    pub fn of_copy(&self, body: &Body<'tcx>, start: Local) -> Option<Uses> {
        // A parameter gets its value from the caller.
        let is_param = start.as_usize() <= body.arg_count;
        if !is_param && !self.assigned_once(start) || is_param && self.assignments(start) > 0 {
            return None;
        }
        let mut uses = Uses {
            locals: BTreeSet::new(),
            borrows: Vec::new(),
            passed: Vec::new(),
            read: false,
            changed: false,
            moves: 0,
            whole: false,
            fields: BTreeSet::new(),
        };
        // A local and the field of the copy it was moved out of.
        let mut held: Vec<(Local, Option<FieldIdx>)> = vec![(start, None)];
        while let Some((local, part)) = held.pop() {
            if !uses.locals.insert(local) {
                continue;
            }
            if local != start && !self.assigned_once(local) {
                return None;
            }
            for site in self.of(local) {
                uses.add(body, site, part, &mut held);
            }
        }
        Some(uses)
    }
}

impl Uses {
    fn add(
        &mut self,
        body: &Body<'_>,
        site: &PlaceUse<'_>,
        part: Option<FieldIdx>,
        held: &mut Vec<(Local, Option<FieldIdx>)>,
    ) {
        let field = part.or_else(|| match site.place.projection.first() {
            Some(&ProjectionElem::Field(field, _)) => Some(field),
            _ => None,
        });
        match site.context {
            PlaceContext::NonUse(_)
            | PlaceContext::MutatingUse(MutatingUseContext::Drop)
            | PlaceContext::NonMutatingUse(NonMutatingUseContext::PlaceMention) => return,
            PlaceContext::NonMutatingUse(NonMutatingUseContext::Inspect)
                if is_fake_read(body, site.location) =>
            {
                return;
            }
            PlaceContext::MutatingUse(_) if site.place.projection.is_empty() => {
                // The assignment that `assigned_once` counted, or a borrow to change the copy.
                if matches!(
                    site.context,
                    PlaceContext::MutatingUse(
                        MutatingUseContext::Borrow | MutatingUseContext::RawBorrow
                    )
                ) {
                    self.changed = true;
                } else {
                    return;
                }
            }
            PlaceContext::NonMutatingUse(NonMutatingUseContext::Move) => {
                if let Some(to) = moved_into(body, site.location) {
                    held.push((to, field));
                    if field.is_none() && !site.place.projection.is_empty() {
                        self.whole = true;
                    }
                    if let Some(field) = field {
                        self.fields.insert(field);
                    }
                    return;
                }
                self.moves += 1;
                if part.is_none() && site.place.projection.is_empty() {
                    self.passed.push(site.location);
                }
            }
            PlaceContext::NonMutatingUse(
                NonMutatingUseContext::SharedBorrow
                | NonMutatingUseContext::FakeBorrow
                | NonMutatingUseContext::Copy
                | NonMutatingUseContext::Inspect
                | NonMutatingUseContext::Projection,
            ) => {
                self.read = true;
                if part.is_none() && site.place.projection.is_empty() {
                    self.borrows.push(site.location);
                }
            }
            PlaceContext::NonMutatingUse(NonMutatingUseContext::RawBorrow)
            | PlaceContext::MutatingUse(_) => {
                self.changed = true;
            }
        }
        match field {
            Some(field) => {
                self.fields.insert(field);
            }
            None => self.whole = true,
        }
    }
}

/// `FakeRead` marks a `let` or `match`; it reads nothing.
fn is_fake_read(body: &Body<'_>, location: Location) -> bool {
    body.basic_blocks[location.block]
        .statements
        .get(location.statement_index)
        .is_some_and(|statement| matches!(statement.kind, StatementKind::FakeRead(_)))
}

/// The local that the move at `location` goes to, when that is all the statement does.
fn moved_into(body: &Body<'_>, location: Location) -> Option<Local> {
    let statement = body.basic_blocks[location.block]
        .statements
        .get(location.statement_index)?;
    let StatementKind::Assign(assign) = &statement.kind else {
        return None;
    };
    let (to, Rvalue::Use(Operand::Move(_), _)) = &**assign else {
        return None;
    };
    to.as_local()
        .filter(|&local| local != rustc_middle::mir::RETURN_PLACE)
}

impl<'tcx> Visitor<'tcx> for PlaceUses<'tcx> {
    fn visit_place(&mut self, place: &Place<'tcx>, context: PlaceContext, location: Location) {
        self.by_local
            .entry(place.local)
            .or_default()
            .push(PlaceUse {
                place: *place,
                context,
                location,
            });
    }
}
