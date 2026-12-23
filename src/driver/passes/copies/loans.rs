//! Whether the borrow checker would accept a reference where the code makes a copy.
//!
//! A reference in place of the copy lives as long as the copy and everything borrowed from it.
//! The borrow checker already lists, for each loan, every place that conflicts with it, also
//! where the loan is over; so the reference is fine if none of those places comes while it
//! would live, for each loan that the copied reference comes from.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rustc_borrowck::consumers::{BodyWithBorrowckFacts, BorrowData};
use rustc_hir::def_id::LocalDefId;
use rustc_infer::infer::TyCtxtInferExt as _;
use rustc_middle::mir::{
    BasicBlock, Body, Local, Location, Operand, Place, PlaceRef, ProjectionElem, Rvalue,
    StatementKind, TerminatorKind,
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::sym;
use rustc_trait_selection::infer::InferCtxtExt as _;

/// Above this many places in the code of one body its facts are not worth their memory.
const MAX_LOCATIONS: usize = 60_000;

/// A `Location` as a number: the position of its statement in the whole body.
type Index = usize;

pub struct Loans<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
    facts: &'a BodyWithBorrowckFacts<'tcx>,
    /// The first index of each block.
    starts: Vec<Index>,
    /// Region to the regions its loans flow into, and back.
    into: HashMap<usize, HashSet<usize>>,
    from: HashMap<usize, HashSet<usize>>,
    uses: Accesses,
    drops: Accesses,
    /// Regions that a use, or a drop, of a local reaches.
    used_regions: Vec<(Local, usize)>,
    dropped_regions: Vec<(Local, usize)>,
    definitions: HashSet<(Local, Index)>,
    /// How often each loan is broken where.
    broken: HashMap<(usize, Index), usize>,
    /// Where an assignment ends a loan.
    killed: HashSet<(usize, Index)>,
}

type Accesses = BTreeMap<Local, Vec<Index>>;

impl<'a, 'tcx> Loans<'a, 'tcx> {
    pub fn new(
        tcx: TyCtxt<'tcx>,
        def: LocalDefId,
        facts: &'a BodyWithBorrowckFacts<'tcx>,
    ) -> Option<Self> {
        let input = facts.input_facts.as_deref()?;
        let mut starts = Vec::new();
        let mut next = 0;
        for data in facts.body.basic_blocks.iter() {
            starts.push(next);
            next += data.statements.len() + 1;
        }
        if next > MAX_LOCATIONS {
            return None;
        }
        // The compiler numbers two points for each statement, in the same order.
        let mut into: HashMap<usize, HashSet<usize>> = HashMap::new();
        let mut from: HashMap<usize, HashSet<usize>> = HashMap::new();
        let mut last = None;
        for &(outer, inner, _) in &input.subset_base {
            // A constraint that holds everywhere is listed once for each point.
            if last.replace((outer, inner)) == Some((outer, inner)) {
                continue;
            }
            into.entry(outer.as_usize())
                .or_default()
                .insert(inner.as_usize());
            from.entry(inner.as_usize())
                .or_default()
                .insert(outer.as_usize());
        }
        let mut uses = Accesses::new();
        for &(local, point) in &input.var_used_at {
            uses.entry(local).or_default().push(point.as_usize() / 2);
        }
        let mut drops = Accesses::new();
        for &(local, point) in &input.var_dropped_at {
            drops.entry(local).or_default().push(point.as_usize() / 2);
        }
        let mut broken: HashMap<(usize, Index), usize> = HashMap::new();
        for &(point, loan) in &input.loan_invalidated_at {
            *broken
                .entry((loan.as_usize(), point.as_usize() / 2))
                .or_default() += 1;
        }
        Some(Self {
            tcx,
            def,
            facts,
            starts,
            into,
            from,
            uses,
            drops,
            used_regions: input
                .use_of_var_derefs_origin
                .iter()
                .map(|&(local, region)| (local, region.as_usize()))
                .collect(),
            dropped_regions: input
                .drop_of_var_derefs_origin
                .iter()
                .map(|&(local, region)| (local, region.as_usize()))
                .collect(),
            definitions: input
                .var_defined_at
                .iter()
                .map(|&(local, point)| (local, point.as_usize() / 2))
                .collect(),
            broken,
            killed: input
                .loan_killed_at
                .iter()
                .map(|&(loan, point)| (loan.as_usize(), point.as_usize() / 2))
                .collect(),
        })
    }

    /// Whether the reference that `call` copies could stand in for the copy that `copy` holds.
    pub fn allow_reference(&self, call: Location, ty: Ty<'tcx>, copy: &BTreeSet<Local>) -> bool {
        let TerminatorKind::Call { args, .. } =
            &self.body().basic_blocks[call.block].terminator.kind
        else {
            return false;
        };
        let [source] = &**args else {
            return false;
        };
        let Some(sources) = self.loans_behind(&source.node) else {
            return false;
        };
        let alive = self.alive(copy);
        if self.waits(call, &alive) && !self.is_sync(ty) {
            return false;
        }
        sources
            .into_iter()
            .all(|loan| self.unbroken(loan, call, &alive))
    }

    fn body(&self) -> &'a Body<'tcx> {
        &self.facts.body
    }

    fn index(&self, location: Location) -> Index {
        self.starts[location.block.as_usize()] + location.statement_index
    }

    fn location(&self, index: Index) -> Location {
        let block = self.starts.partition_point(|&start| start <= index) - 1;
        Location {
            block: BasicBlock::from_usize(block),
            statement_index: index - self.starts[block],
        }
    }

    fn before(&self, index: Index) -> Vec<Index> {
        let at = self.location(index);
        if at.statement_index > 0 {
            return vec![index - 1];
        }
        self.body().basic_blocks.predecessors()[at.block]
            .iter()
            .map(|&block| self.index(self.body().terminator_loc(block)))
            .collect()
    }

    fn after(&self, index: Index) -> Vec<Index> {
        let at = self.location(index);
        let data = &self.body().basic_blocks[at.block];
        if at.statement_index < data.statements.len() {
            return vec![index + 1];
        }
        data.terminator
            .successors()
            .map(|block| self.starts[block.as_usize()])
            .collect()
    }

    /// The loans that `reference` may come from. `None` when a raw pointer, which the borrow
    /// checker does not watch, is on the way.
    fn loans_behind(&self, reference: &Operand<'tcx>) -> Option<Vec<usize>> {
        let ty::Ref(region, ..) = reference.ty(self.body(), self.tcx).kind() else {
            return None;
        };
        let ty::ReVar(region) = region.kind() else {
            return None;
        };
        let origins = reachable(&self.from, [region.as_usize()]);
        if self.lent_by_raw_pointer(&origins) {
            return None;
        }
        Some(
            self.facts
                .borrow_set
                .iter_enumerated()
                .filter(|(_, data)| origins.contains(&data.region().as_usize()))
                .map(|(loan, _)| loan.as_usize())
                .collect(),
        )
    }

    /// Whether one of the references of `origins` points into what a raw pointer points to. The
    /// borrow checker keeps no loan for those.
    fn lent_by_raw_pointer(&self, origins: &HashSet<usize>) -> bool {
        self.body().basic_blocks.iter().any(|data| {
            data.statements.iter().any(|statement| {
                matches!(&statement.kind, StatementKind::Assign(assign)
                    if matches!(&assign.1, Rvalue::Ref(region, _, place)
                        if self.through_raw_pointer(place)
                            && matches!(region.kind(), ty::ReVar(region)
                                if origins.contains(&region.as_usize()))))
            })
        })
    }

    fn through_raw_pointer(&self, place: &Place<'tcx>) -> bool {
        place
            .iter_projections()
            .any(|(base, elem): (PlaceRef<'tcx>, _)| {
                matches!(elem, ProjectionElem::Deref)
                    && base.ty(self.body(), self.tcx).ty.is_raw_ptr()
            })
    }

    /// Where the copy, or something borrowed from it, is still needed. The copy's own drop does
    /// not count: a reference has none.
    fn alive(&self, copy: &BTreeSet<Local>) -> HashSet<Index> {
        let lent = self
            .facts
            .borrow_set
            .iter()
            .filter(|data| copy.contains(&data.borrowed_place().local))
            .map(|data: &BorrowData<'tcx>| data.region().as_usize());
        let regions = reachable(&self.into, lent);
        let mut alive = HashSet::new();
        for &local in copy {
            self.extend_alive(local, &self.uses, &mut alive);
        }
        let mut done = BTreeSet::new();
        for &(local, region) in &self.used_regions {
            if regions.contains(&region) && done.insert(local) {
                self.extend_alive(local, &self.uses, &mut alive);
            }
        }
        done.clear();
        for &(local, region) in &self.dropped_regions {
            if regions.contains(&region) && done.insert(local) {
                self.extend_alive(local, &self.drops, &mut alive);
            }
        }
        alive
    }

    /// Adds the places from which control may reach an access of `local` before it gets a new
    /// value.
    fn extend_alive(&self, local: Local, accesses: &Accesses, alive: &mut HashSet<Index>) {
        let mut seen = HashSet::new();
        let mut stack = accesses.get(&local).cloned().unwrap_or_default();
        while let Some(index) = stack.pop() {
            if !seen.insert(index) {
                continue;
            }
            stack.extend(
                self.before(index)
                    .into_iter()
                    .filter(|&before| !self.definitions.contains(&(local, before))),
            );
        }
        alive.extend(seen);
    }

    /// Whether an `.await` comes while the reference would live.
    fn waits(&self, call: Location, alive: &HashSet<Index>) -> bool {
        self.walk(call, alive, |_| false).into_iter().any(|index| {
            let at = self.location(index);
            let data = &self.body().basic_blocks[at.block];
            at.statement_index == data.statements.len()
                && matches!(data.terminator.kind, TerminatorKind::Yield { .. })
        })
    }

    /// Whether nothing conflicts with `loan` from `call` on, while the reference would live.
    fn unbroken(&self, loan: usize, call: Location, alive: &HashSet<Index>) -> bool {
        self.walk(call, alive, |index| self.killed.contains(&(loan, index)))
            .into_iter()
            .all(|index| !self.breaks(loan, index))
    }

    /// The places after `call` where the reference would live, up to those that `stop`.
    fn walk(
        &self,
        call: Location,
        alive: &HashSet<Index>,
        stop: impl Fn(Index) -> bool,
    ) -> HashSet<Index> {
        let mut seen = HashSet::new();
        let mut stack = self.after(self.index(call));
        while let Some(index) = stack.pop() {
            if alive.contains(&index) && seen.insert(index) && !stop(index) {
                stack.extend(self.after(index));
            }
        }
        seen
    }

    fn breaks(&self, loan: usize, index: Index) -> bool {
        let Some(&count) = self.broken.get(&(loan, index)) else {
            return false;
        };
        // The facts say that each `.await` breaks the loans of locals where it resumes. The
        // borrow checker knows that `async` code does not move then, and allows them.
        let at = self.location(index);
        let of_local = self
            .facts
            .borrow_set
            .iter()
            .nth(loan)
            .is_some_and(|data| !data.borrowed_place().is_indirect());
        let resumes = if of_local && at.statement_index == 0 {
            self.body()
                .basic_blocks
                .iter()
                .filter(|data| {
                    matches!(data.terminator.kind,
                        TerminatorKind::Yield { resume, .. } if resume == at.block)
                })
                .count()
        } else {
            0
        };
        count > resumes
    }

    /// Whether another thread may hold a reference to a `ty`, as the futures of a
    /// multi-threaded runtime need.
    fn is_sync(&self, ty: Ty<'tcx>) -> bool {
        let Some(sync) = self.tcx.get_diagnostic_item(sym::Sync) else {
            return false;
        };
        let ty = self.tcx.erase_and_anonymize_regions(ty);
        let infcx = self
            .tcx
            .infer_ctxt()
            .build(ty::TypingMode::non_body_analysis());
        infcx
            .type_implements_trait(sync, [ty], self.tcx.param_env(self.def))
            .must_apply_modulo_regions()
    }
}

/// The regions that a walk along `edges` from `start` reaches, `start` included.
fn reachable(
    edges: &HashMap<usize, HashSet<usize>>,
    start: impl IntoIterator<Item = usize>,
) -> HashSet<usize> {
    let mut seen = HashSet::new();
    let mut stack: Vec<usize> = start.into_iter().collect();
    while let Some(region) = stack.pop() {
        if seen.insert(region) {
            stack.extend(edges.get(&region).into_iter().flatten());
        }
    }
    seen
}
