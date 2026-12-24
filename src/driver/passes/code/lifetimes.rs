//! How the lifetimes of a signature hang together, which the texts of its types leave out.

use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_middle::ty::{
    self, Region, Ty, TyCtxt, TypeSuperVisitable as _, TypeVisitable as _, TypeVisitor,
};

/// The lifetimes of the signature of `owner` in the order they are in: `s` for one that has to be
/// `'static`, a number for another one, the same for the same lifetime. Equal for two functions
/// of one signature when a call of one can be a call of the other, whatever the lifetimes are
/// called and whether they are written at all. At the end, which ones have to outlive which.
pub(super) fn ties(tcx: TyCtxt<'_>, owner: LocalDefId) -> String {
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
    if tcx
        .opt_associated_item(owner.to_def_id())
        .is_some_and(|item| item.is_method())
        && let Some(receiver) = inputs.next()
        && let ty::Ref(borrow, ..) = receiver.kind()
    {
        ties.visit_region(borrow);
    }
    for input in inputs {
        input.visit_with(&mut ties);
    }
    signature.output().visit_with(&mut ties);
    let number = |region| ties.seen.iter().position(|&seen| seen == region);
    let mut outlives: Vec<String> = bounds
        .iter()
        .filter_map(|&(longer, other)| Some(format!("{}:{} ", number(longer)?, number(other)?)))
        .collect();
    outlives.sort();
    ties.text + &outlives.concat()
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
