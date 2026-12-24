//! Items inside a function, which the tree has as one label each.

use rustc_hir as hir;
use rustc_hir::HirId;
use rustc_hir::def_id::DefId;
use rustc_hir::intravisit::{self, Visitor};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeVisitableExt as _, TypeckResults};

use crate::hir_util;

/// What the names in the item stand for, in order. The same text with the same names is the
/// same code. `typeck` is that of the function around it.
pub(super) fn names<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    item: &'tcx hir::Item<'tcx>,
) -> Vec<Option<DefId>> {
    let mut names = Names {
        tcx,
        typeck,
        found: Vec::new(),
    };
    names.visit_item(item);
    names.found
}

struct Names<'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    found: Vec<Option<DefId>>,
}

impl<'tcx> Visitor<'tcx> for Names<'tcx> {
    type NestedFilter = rustc_middle::hir::nested_filter::All;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_nested_body(&mut self, id: hir::BodyId) {
        hir_util::visit_nested_body(self, self.tcx, id, |v| &mut v.typeck);
    }

    fn visit_path(&mut self, path: &hir::Path<'tcx>, _id: HirId) {
        self.found.push(path.res.opt_def_id());
        intravisit::walk_path(self, path);
    }

    /// The names that only the type before them gives a meaning: `value.name()`, `Type::name`.
    fn visit_id(&mut self, id: HirId) {
        if id.owner == self.typeck.hir_owner
            && let Some(did) = self.typeck.type_dependent_def_id(id)
        {
            self.found.push(Some(did));
        }
    }
}

/// Whether the item is a `static` that changes, other than a cell that is set once.
pub(super) fn is_state<'tcx>(tcx: TyCtxt<'tcx>, item: &hir::Item<'tcx>) -> bool {
    let hir::ItemKind::Static(mutability, ..) = item.kind else {
        return false;
    };
    let ty = tcx
        .type_of(item.owner_id)
        .instantiate_identity()
        .skip_normalization();
    let set_once = matches!(ty.kind(), ty::Adt(adt, _)
        if matches!(tcx.item_name(adt.did()).as_str(), "OnceLock" | "LazyLock" | "OnceCell" | "Lazy"));
    let env = ty::TypingEnv::non_body_analysis(tcx, item.owner_id);
    // What is behind a pointer, such as an `Arc<Mutex<..>>`, is only in the arguments.
    let mut parts = ty.walk().filter_map(ty::GenericArg::as_type);
    if set_once {
        parts.next();
    }
    mutability.is_mut()
        || parts.any(|part: Ty<'tcx>| {
            let part = ty::fold_regions(tcx, part, |_, _| tcx.lifetimes.re_erased);
            !part.has_escaping_bound_vars() && !part.is_freeze(tcx, env)
        })
}
