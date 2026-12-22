//! Function bodies that a macro of another package moved out of the function.
//!
//! `#[salsa::tracked] fn len(db: &dyn Db, file: File) -> u32 { .. }` becomes a `len` that reads
//! a cache, and beside it a `const _: () = { .. };` whose impl holds the body as written, in a
//! function of its own. The macro wrote both items, so neither looks like code of the
//! workspace, but the body is, and it is the body of `len`.

use std::collections::HashMap;

use rustc_hir::ItemKind;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::LocalDefId;
use rustc_middle::ty::TyCtxt;
use rustc_span::ExpnId;

#[derive(Default)]
pub struct MovedBodies {
    /// The function that holds the body as written, by the function it was written for.
    holds_body_of: HashMap<LocalDefId, LocalDefId>,
    /// The other way around.
    written_for: HashMap<LocalDefId, LocalDefId>,
}

impl MovedBodies {
    pub fn new(tcx: TyCtxt<'_>) -> Self {
        // Functions at module level with a name from the code and a body from a macro, by the
        // expansion that wrote the body; `None` when it wrote several.
        let mut wrappers: HashMap<ExpnId, Option<LocalDefId>> = HashMap::new();
        let mut nested = Vec::new();
        for item_id in tcx.hir_crate_items(()).free_items() {
            let item = tcx.hir_item(item_id);
            let ItemKind::Fn { ident, body, .. } = item.kind else {
                continue;
            };
            let function = item.owner_id.def_id;
            let body = tcx.hir_body(body).value.span;
            let in_module = is_module(tcx, tcx.local_parent(function));
            if in_module && body.from_expansion() && !ident.span.from_expansion() {
                wrappers
                    .entry(body.ctxt().outer_expn())
                    .and_modify(|function| *function = None)
                    .or_insert(Some(function));
            } else if !in_module && !body.from_expansion() {
                nested.push(function);
            }
        }
        // By the wrapper: the outermost function with a body from the code, `None` for several.
        let mut found: HashMap<LocalDefId, Option<LocalDefId>> = HashMap::new();
        if wrappers.is_empty() {
            return Self::default();
        }
        for &function in &nested {
            if let Some(wrapper) = wrapper_of(tcx, function, &wrappers) {
                found
                    .entry(wrapper)
                    .and_modify(|inner| *inner = None)
                    .or_insert(Some(function));
            }
        }
        let mut moved = Self::default();
        for (wrapper, inner) in found {
            if let Some(inner) = inner {
                moved.holds_body_of.insert(wrapper, inner);
                moved.written_for.insert(inner, wrapper);
            }
        }
        moved
    }

    /// The function that holds the body as written for `wrapper`.
    pub fn body_of(&self, wrapper: LocalDefId) -> Option<LocalDefId> {
        self.holds_body_of.get(&wrapper).copied()
    }

    /// The function whose body `inner` holds.
    pub fn written_for(&self, inner: LocalDefId) -> Option<LocalDefId> {
        self.written_for.get(&inner).copied()
    }
}

/// The function that the expansion around `inner` wrote beside the `const _` with `inner` in it;
/// `None` for a function inside another one with a body from the code.
fn wrapper_of(
    tcx: TyCtxt<'_>,
    inner: LocalDefId,
    wrappers: &HashMap<ExpnId, Option<LocalDefId>>,
) -> Option<LocalDefId> {
    let mut outer = tcx.local_parent(inner);
    while !is_module(tcx, tcx.local_parent(outer)) {
        if matches!(tcx.def_kind(outer), DefKind::Fn | DefKind::AssocFn)
            && !tcx
                .hir_maybe_body_owned_by(outer)?
                .value
                .span
                .from_expansion()
        {
            return None;
        }
        outer = tcx.local_parent(outer);
    }
    if tcx.def_kind(outer) != DefKind::Const {
        return None;
    }
    let written_by = tcx.hir_expect_item(outer).span.ctxt().outer_expn();
    wrappers.get(&written_by).copied().flatten()
}

fn is_module(tcx: TyCtxt<'_>, def_id: LocalDefId) -> bool {
    tcx.def_kind(def_id) == DefKind::Mod
}
