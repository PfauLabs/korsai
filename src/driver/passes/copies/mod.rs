//! `needless-clone`: copies of heap data that a reference to the original could replace.
//!
//! Runs before rustc's own analysis: the borrow checker's view of a body (`mir_promoted`) is
//! gone once later passes took it, and rustc does not build it again for a function that did not
//! change since the last incremental build.

mod candidates;
pub mod faithful;
mod loans;
mod params;
mod types;
mod uses;

use std::collections::BTreeSet;

use rustc_borrowck::consumers::{ConsumerOptions, get_bodies_with_borrowck_facts};
use rustc_data_structures::fx::{FxHashMap, FxHashSet};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_middle::mir::{Body, Local, Location, TerminatorKind};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::Span;

use korsai::wire::{
    CanonicalKey, CopyUse, CrateFacts, RawForcedClone, RawNeedlessClone, RawReadParam,
};

use crate::files::{FilePathCache, span_end};
use crate::keys::KeyBuilder;

use self::candidates::{Bodies, Candidate, Role};
use self::loans::Loans;
use self::params::{Argument, ReadParam};
use self::uses::{PlaceUses, Uses};

/// A copy that need not be made.
pub struct NeedlessClone {
    body: LocalDefId,
    span: Span,
    copied: String,
    borrow: Option<String>,
    ty: String,
    binding: Option<String>,
    usage: CopyUse,
    /// Types in the copy whose `Clone` somebody wrote by hand.
    hand_cloned: Vec<DefId>,
    in_loop: bool,
}

/// A copy made for a parameter that a function takes by value.
struct ForcedClone {
    body: LocalDefId,
    span: Span,
    copied: String,
    argument: Argument,
    hand_cloned: Vec<DefId>,
}

/// What the crate copies without need, in source order of the functions.
#[derive(Default)]
pub struct Copies {
    needless: Vec<NeedlessClone>,
    forced: Vec<ForcedClone>,
    params: Vec<ReadParam>,
}

pub fn find(tcx: TyCtxt<'_>) -> Copies {
    let mut found = Copies {
        params: params::collect(tcx),
        ..Copies::default()
    };
    for (root, bodies) in candidates::collect(tcx) {
        check_root(tcx, root, &bodies, &mut found);
    }
    found
}

/// Adds the findings to `facts`.
pub fn finish(
    tcx: TyCtxt<'_>,
    keys: &KeyBuilder<'_, '_>,
    paths: &FilePathCache,
    copies: Copies,
    facts: &mut CrateFacts,
) {
    facts.needless_clones = copies
        .needless
        .into_iter()
        .filter_map(|clone| {
            let (file, line, column) = paths.span_location(tcx, clone.span);
            let owner = clone.body.to_def_id();
            Some(RawNeedlessClone {
                file: file?,
                line,
                column,
                end: span_end(tcx, clone.span),
                module: keys.module_path(owner),
                holder: keys.holder(owner),
                copied: clone.copied,
                borrow: clone.borrow,
                ty: clone.ty,
                binding: clone.binding,
                usage: clone.usage,
                hand_cloned: own_types(keys, &clone.hand_cloned)?,
                in_loop: clone.in_loop,
            })
        })
        .collect();
    facts
        .needless_clones
        .sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
    facts.forced_clones = copies
        .forced
        .into_iter()
        .filter_map(|clone| {
            let (file, line, column) = paths.span_location(tcx, clone.span);
            let owner = clone.body.to_def_id();
            Some(RawForcedClone {
                file: file?,
                line,
                column,
                module: keys.module_path(owner),
                holder: keys.holder(owner),
                copied: clone.copied,
                callee: keys.key_for_def(clone.argument.function)?,
                index: u32::try_from(clone.argument.index).ok()?,
                hand_cloned: own_types(keys, &clone.hand_cloned)?,
            })
        })
        .collect();
    facts
        .forced_clones
        .sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
    facts.read_params = copies
        .params
        .into_iter()
        .filter_map(|param| {
            Some(RawReadParam {
                function: keys.key_for_def(param.function.to_def_id())?,
                index: u32::try_from(param.index).ok()?,
                name: param.name,
                ty: param.ty,
                borrowed: param.borrowed,
            })
        })
        .collect();
}

/// The types of the workspace among `types`. A `Clone` of theirs may do more than copy, such
/// as start with an empty cache; whether it does is known where it is written. `None` when one
/// of them has no name outside its function.
fn own_types(keys: &KeyBuilder<'_, '_>, types: &[DefId]) -> Option<Vec<CanonicalKey>> {
    types
        .iter()
        .filter(|&&did| keys.is_workspace_def(did))
        .map(|&did| keys.key_for_def(did))
        .collect()
}

/// A copy whose uses would allow a reference, if the borrow checker does too.
struct Pending<'a, 'tcx> {
    candidate: &'a Candidate,
    body: LocalDefId,
    call: Location,
    ty: Ty<'tcx>,
    uses: Uses,
    argument: Option<Argument>,
    /// What holds the future of that call, if it is `async`.
    future: BTreeSet<Local>,
    hand_cloned: Vec<DefId>,
    in_loop: bool,
}

/// `bodies` maps the bodies of `root` (closures and `async` blocks included) to their
/// candidates.
fn check_root(tcx: TyCtxt<'_>, root: LocalDefId, bodies: &Bodies, found: &mut Copies) {
    let mut nested = tcx.nested_bodies_within(root).iter().chain([root]);
    // Evaluating a constant may have used up a body already.
    if nested.any(|body| tcx.mir_promoted(body).0.is_stolen()) {
        return;
    }
    let mut pending = Vec::new();
    for (&def, candidates) in bodies {
        let (body, _) = tcx.mir_promoted(def);
        let body = &*body.borrow();
        if body.tainted_by_errors.is_some() || body.should_skip() {
            return;
        }
        pending.extend(readable(tcx, def, body, candidates));
    }
    if pending.is_empty()
        || tcx
            .ensure_result()
            .check_coroutine_obligations(root)
            .is_err()
    {
        return;
    }
    let borrowed = pending
        .iter()
        .any(|copy| copy.uses.only_read() || copy.argument.is_some());
    let facts = if borrowed {
        get_bodies_with_borrowck_facts(tcx, root, ConsumerOptions::PoloniusInputFacts)
    } else {
        FxHashMap::default()
    };
    let loans: FxHashMap<LocalDefId, Loans<'_, '_>> = bodies
        .keys()
        .filter_map(|&def| Some((def, Loans::new(tcx, def, facts.get(&def)?)?)))
        .collect();
    for copy in pending {
        let could_borrow = (copy.uses.only_read() || copy.argument.is_some())
            && loans.get(&copy.body).is_some_and(|loans| {
                loans.allow_reference(copy.call, copy.ty, &copy.uses.locals, &copy.future)
            });
        if let Some(argument) = copy.argument {
            if could_borrow {
                found.forced.push(ForcedClone {
                    body: copy.body,
                    span: copy.candidate.span,
                    copied: copy.candidate.copied.clone(),
                    argument,
                    hand_cloned: copy.hand_cloned,
                });
            }
            continue;
        }
        let usage = if could_borrow {
            CopyUse::Read
        } else if let Some(usage) = one_field(tcx, &copy) {
            usage
        } else {
            continue;
        };
        found.needless.push(NeedlessClone {
            body: copy.body,
            span: copy.candidate.span,
            copied: copy.candidate.copied.clone(),
            borrow: copy.candidate.borrow.clone(),
            ty: types::text(tcx, copy.ty),
            binding: copy.candidate.binding().map(str::to_owned),
            usage,
            hand_cloned: copy.hand_cloned,
            in_loop: copy.in_loop,
        });
    }
}

/// The candidates of one body that copy heap data.
fn readable<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
    body: &Body<'tcx>,
    candidates: &'a [Candidate],
) -> Vec<Pending<'a, 'tcx>> {
    let mut pending = Vec::new();
    let mut place_uses = None;
    let env = ty::TypingEnv::non_body_analysis(tcx, tcx.typeck_root_def_id(def.to_def_id()));
    for (block, data) in body.basic_blocks.iter_enumerated() {
        let TerminatorKind::Call {
            args, destination, ..
        } = &data.terminator.kind
        else {
            continue;
        };
        let span = data.terminator.source_info.span;
        let Some(candidate) = candidates.iter().find(|candidate| candidate.span == span) else {
            continue;
        };
        let ([source], Some(local)) = (&**args, destination.as_local()) else {
            continue;
        };
        let ty = body.local_decls[local].ty;
        let source_ty = source.node.ty(body, tcx).peel_refs();
        if data.is_cleanup || !types::owns_heap(tcx, ty) {
            continue;
        }
        let differences = types::differences(tcx, env, ty);
        if differences.interior_mutability {
            continue;
        }
        let place_uses = place_uses.get_or_insert_with(|| PlaceUses::new(body));
        let call = Location {
            block,
            statement_index: data.statements.len(),
        };
        let Some(uses) = place_uses.of_copy(body, local) else {
            continue;
        };
        let passed = uses.only_passed().and_then(|call| {
            let holds = |local| uses.locals.contains(&local);
            Some((call, params::argument(tcx, body, call, holds)?))
        });
        let future = match passed {
            Some((call, argument)) if tcx.asyncness(argument.function).is_async() => {
                params::awaited(tcx, body, place_uses, call)
            }
            _ => Some(BTreeSet::new()),
        };
        let Some(future) = future else {
            continue;
        };
        let argument = passed.map(|(_, argument)| argument);
        if argument.is_none()
            && source_ty != ty
            && !types::takes_unsized(tcx, body, source_ty, place_uses, &uses)
        {
            continue;
        }
        pending.push(Pending {
            candidate,
            body: def,
            call,
            ty,
            uses,
            argument,
            future,
            hand_cloned: differences.hand_cloned,
            in_loop: repeats(body, call),
        });
    }
    pending
}

/// The copy of a whole struct for one field, when other fields own heap data.
fn one_field<'tcx>(tcx: TyCtxt<'tcx>, copy: &Pending<'_, 'tcx>) -> Option<CopyUse> {
    let ty::Adt(adt, args) = copy.ty.kind() else {
        return None;
    };
    // `Config { port, ..base.clone() }` moves every other field out of the copy.
    if !adt.is_struct() || copy.candidate.role == Role::StructBase {
        return None;
    }
    let used = copy.uses.only_field()?;
    let fields = &adt.non_enum_variant().fields;
    let wasted: Vec<String> = fields
        .iter_enumerated()
        .filter(|&(index, field)| {
            index != used && types::owns_heap(tcx, field.ty(tcx, args).skip_normalization())
        })
        .map(|(_, field)| field.name.as_str().to_owned())
        .collect();
    let used = fields[used].name.as_str().to_owned();
    (!wasted.is_empty()).then_some(CopyUse::Field { used, wasted })
}

/// Whether the call runs again within one run of the body.
fn repeats(body: &Body<'_>, call: Location) -> bool {
    let mut seen = FxHashSet::default();
    let mut stack = vec![call.block];
    while let Some(block) = stack.pop() {
        for next in body.basic_blocks[block].terminator.successors() {
            if next == call.block {
                return true;
            }
            if seen.insert(next) {
                stack.push(next);
            }
        }
    }
    false
}
