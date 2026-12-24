//! How the lifetimes of a signature hang together, which the texts of its types leave out.

use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_middle::ty::{
    self, Region, Ty, TyCtxt, TypeSuperVisitable as _, TypeVisitable as _, TypeVisitor,
};

/// The lifetimes of the signature of `owner` in the order they are in: `s` for one that has to be
/// `'static`, a number for another one, the same for the same lifetime. Equal for two functions
/// of one signature when a call of one can be a call of the other, whatever the lifetimes are
/// called and whether they are written at all. At the end, which ones have to outlive which, and
/// `self:` with those that hang together with a lifetime of `Self` that a call cannot shorten.
pub(super) fn ties<'tcx>(tcx: TyCtxt<'tcx>, owner: LocalDefId) -> String {
    let signature = tcx
        .fn_sig(owner)
        .instantiate_identity()
        .skip_normalization();
    let signature = tcx.liberate_late_bound_regions(owner.to_def_id(), signature);
    let clauses = tcx.clauses_of(owner).instantiate_identity(tcx).clauses;
    let bounds: Vec<_> = clauses
        .into_iter()
        .filter_map(|clause| clause.skip_normalization().as_region_outlives_clause())
        .map(ty::Binder::skip_binder)
        .map(|bound| (bound.0, bound.1))
        .collect();
    let mut ties = Ties {
        tcx,
        is_static: bounds
            .iter()
            .filter(|(_, other)| other.is_static())
            .map(|&(longer, _)| longer)
            .collect(),
        seen: Vec::new(),
        opened: Vec::new(),
        text: String::new(),
    };
    let mut inputs = signature.inputs().iter();
    // A method that does not touch `self` is a copy of one of any other type.
    let of_self = if tcx
        .opt_associated_item(owner.to_def_id())
        .is_some_and(|item| item.is_method())
        && let Some(receiver) = inputs.next()
    {
        let owner = if let ty::Ref(borrow, inner, _) = receiver.kind() {
            ties.visit_region(borrow);
            inner
        } else {
            *receiver
        };
        fixed_regions(tcx, *receiver, owner)
    } else {
        Vec::new()
    };
    for input in inputs {
        input.visit_with(&mut ties);
    }
    let is_of_self = |region: &Region<'tcx>| of_self.contains(region);
    let tied_to_self: Vec<String> = (ties.seen.iter().enumerate())
        .filter(|&(_, region)| {
            is_of_self(region)
                || bounds.iter().any(|(longer, other)| {
                    (longer == region && is_of_self(other))
                        || (other == region && is_of_self(longer))
                })
        })
        .map(|(number, _)| format!("self:{number} "))
        .collect();
    signature.output().visit_with(&mut ties);
    let number = |region| ties.seen.iter().position(|&seen| seen == region);
    let mut outlives: Vec<String> = bounds
        .iter()
        .filter_map(|&(longer, other)| Some(format!("{}:{} ", number(longer)?, number(other)?)))
        .collect();
    outlives.sort();
    ties.text + &outlives.concat() + &tied_to_self.concat()
}

/// The lifetimes in `owner`, the type of `self` behind the `receiver`, that have to be the very ones
/// the caller has: all of them behind a `&mut`, else those that sit in a `Cell` or the like.
fn fixed_regions<'tcx>(
    tcx: TyCtxt<'tcx>,
    receiver: Ty<'tcx>,
    owner: Ty<'tcx>,
) -> Vec<Region<'tcx>> {
    let is_changed = receiver
        .walk()
        .filter_map(ty::GenericArg::as_type)
        .any(|part| matches!(part.kind(), ty::Ref(_, _, mutability) if mutability.is_mut()));
    if is_changed {
        return owner.walk().filter_map(ty::GenericArg::as_region).collect();
    }
    let ty::Adt(adt, args) = owner.kind() else {
        return Vec::new();
    };
    args.iter()
        .zip(tcx.variances_of(adt.did()))
        .filter(|&(_, &variance)| variance == ty::Invariant)
        .filter_map(|(arg, _)| arg.as_region())
        .collect()
}

struct Ties<'tcx> {
    tcx: TyCtxt<'tcx>,
    /// The lifetimes with the bound `: 'static`.
    is_static: Vec<Region<'tcx>>,
    /// The other lifetimes so far; the place is the number.
    seen: Vec<Region<'tcx>>,
    /// The `impl Trait` types whose bounds were read.
    opened: Vec<DefId>,
    text: String,
}

impl<'tcx> TypeVisitor<TyCtxt<'tcx>> for Ties<'tcx> {
    fn visit_ty(&mut self, ty: Ty<'tcx>) {
        ty.super_visit_with(self);
        // What the future of an `async fn` gives is only in its bounds.
        if let ty::Alias(_, alias) = ty.kind()
            && let ty::Opaque { def_id } = alias.kind
            && !self.opened.contains(&def_id)
        {
            self.opened.push(def_id);
            let bounds = self.tcx.explicit_item_bounds(def_id);
            for bound in bounds.iter_instantiated_copied(self.tcx, alias.args) {
                bound.skip_normalization().0.visit_with(self);
            }
        }
    }

    fn visit_region(&mut self, region: Region<'tcx>) {
        let text = match region.kind() {
            ty::ReStatic => "s".to_owned(),
            // One of a `for<'a>` inside.
            ty::ReBound(depth, bound) => format!("{depth:?}.{}", bound.var.as_usize()),
            _ if self.is_static.contains(&region) => "s".to_owned(),
            _ => {
                let known = self.seen.iter().position(|&seen| seen == region);
                let number = known.unwrap_or(self.seen.len());
                if known.is_none() {
                    self.seen.push(region);
                }
                number.to_string()
            }
        };
        self.text.push_str(&text);
        self.text.push(' ');
    }
}
