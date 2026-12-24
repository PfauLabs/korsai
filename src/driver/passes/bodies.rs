//! How much code the body of each production function has: `single-impl-trait` tells an
//! implementation that does something from a stand-in by it.

use std::collections::HashSet;

use rustc_hir::def::DefKind;
use rustc_hir::def_id::LocalDefId;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{BodyId, Expr, FnRetTy};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::TyCtxt;
use rustc_span::Span;

use korsai::wire::RawBodySize;

use crate::keys::KeyBuilder;
use crate::paths;

/// Every production function with a body; impls of standard traits and functions written by a
/// macro are left out.
pub fn collect<'tcx>(tcx: TyCtxt<'tcx>, keys: &KeyBuilder<'_, 'tcx>) -> Vec<RawBodySize> {
    let mut sizes = Vec::new();
    for owner in tcx.hir_body_owners() {
        if !matches!(tcx.def_kind(owner), DefKind::Fn | DefKind::AssocFn)
            || !tcx.has_typeck_results(owner)
            || tcx.def_span(owner).from_expansion()
            || tcx.def_ident_span(owner).is_some_and(Span::from_expansion)
            || in_std_trait_impl(tcx, owner)
        {
            continue;
        }
        let Some(item) = keys.key_for_def(owner.to_def_id()) else {
            continue;
        };
        let Some(decl) = tcx.hir_node_by_def_id(owner).fn_decl() else {
            continue;
        };
        let mut count = Count {
            tcx,
            macro_sites: HashSet::new(),
            size: 0,
        };
        for input in decl.inputs {
            count.visit_ty_unambig(input);
        }
        if let FnRetTy::Return(output) = decl.output {
            count.visit_ty_unambig(output);
        }
        count.visit_body(tcx.hir_body_owned_by(owner));
        sizes.push(RawBodySize {
            item,
            size: count.size,
        });
    }
    sizes
}

fn in_std_trait_impl(tcx: TyCtxt<'_>, owner: LocalDefId) -> bool {
    let Some(parent) = tcx.opt_local_parent(owner) else {
        return false;
    };
    if !matches!(tcx.def_kind(parent), DefKind::Impl { of_trait: true }) {
        return false;
    }
    tcx.impl_opt_trait_ref(parent.to_def_id())
        .is_some_and(|trait_ref| {
            let did = trait_ref.instantiate_identity().skip_normalization().def_id;
            paths::is_std_crate(tcx, did.krate)
        })
}

struct Count<'tcx> {
    tcx: TyCtxt<'tcx>,
    /// Distinct outermost macro call sites already counted toward `size`.
    macro_sites: HashSet<Span>,
    /// Expressions in the body (each macro invocation counted once, plus its handwritten args).
    size: u32,
}

impl<'tcx> Visitor<'tcx> for Count<'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_nested_body(&mut self, id: BodyId) {
        self.visit_body(self.tcx.hir_body(id));
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if !expr.span.from_expansion() || self.macro_sites.insert(expr.span.source_callsite()) {
            self.size = self.size.saturating_add(1);
        }
        intravisit::walk_expr(self, expr);
    }
}
