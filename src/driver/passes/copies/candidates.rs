//! Calls that copy a value, as they are written.

use rustc_attr_ir::LangItem;
use rustc_data_structures::fx::FxIndexMap;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{Expr, ExprKind, Node, PatKind, StructTailExpr};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::Span;

use crate::files::one_line;
use crate::hir_util::is_macro_expansion;

/// The methods that copy their receiver, by the item that defines them.
const COPIES: [&str; 6] = [
    "clone",
    "to_owned",
    "to_string",
    "to_vec",
    "to_path_buf",
    "to_os_string",
];

/// Longest source text quoted in a finding.
const MAX_TEXT: usize = 60;

/// Where a copy stands.
#[derive(PartialEq, Eq)]
pub enum Role {
    /// `let name = value.clone();`
    Binding(String),
    /// `Struct { field, ..value.clone() }`
    StructBase,
    Other,
}

pub struct Candidate {
    /// The whole call, which is also the span of its MIR terminator.
    pub span: Span,
    /// The copied expression.
    pub copied: String,
    /// The code that lends it instead, unless it is too long to quote.
    pub borrow: Option<String>,
    pub role: Role,
}

impl Candidate {
    pub fn binding(&self) -> Option<&str> {
        match &self.role {
            Role::Binding(name) => Some(name),
            Role::StructBase | Role::Other => None,
        }
    }
}

/// Bodies and the candidates in them.
pub type Bodies = FxIndexMap<LocalDefId, Vec<Candidate>>;

/// The candidates of every function, by body: its own, and those of its closures and `async`
/// blocks.
pub fn collect(tcx: TyCtxt<'_>) -> Vec<(LocalDefId, Bodies)> {
    let mut found = Vec::new();
    for root in tcx.hir_body_owners() {
        if !matches!(tcx.def_kind(root), DefKind::Fn | DefKind::AssocFn)
            || tcx.is_const_fn(root.to_def_id())
            || is_macro_expansion(tcx.def_span(root))
        {
            continue;
        }
        let mut finder = Finder {
            tcx,
            root,
            found: Bodies::default(),
        };
        finder.visit_body(tcx.hir_body_owned_by(root));
        if !finder.found.is_empty() {
            found.push((root, finder.found));
        }
    }
    found
}

struct Finder<'tcx> {
    tcx: TyCtxt<'tcx>,
    root: LocalDefId,
    found: Bodies,
}

impl<'tcx> Visitor<'tcx> for Finder<'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> TyCtxt<'tcx> {
        self.tcx
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if let ExprKind::MethodCall(segment, receiver, [], _) = expr.kind
            && COPIES.contains(&segment.ident.as_str())
            && !expr.span.from_expansion()
            && let Some(candidate) = self.candidate(expr, receiver)
        {
            let body = self.tcx.hir_enclosing_body_owner(expr.hir_id);
            self.found.entry(body).or_default().push(candidate);
        }
        intravisit::walk_expr(self, expr);
    }
}

impl<'tcx> Finder<'tcx> {
    fn candidate(&self, expr: &'tcx Expr<'tcx>, receiver: &'tcx Expr<'tcx>) -> Option<Candidate> {
        let typeck = self.tcx.typeck(self.root);
        if typeck.tainted_by_errors.is_some() {
            return None;
        }
        let method = typeck.type_dependent_def_id(expr.hir_id)?;
        let from = typeck.expr_ty(receiver);
        let adjusted = typeck.expr_ty_adjusted(receiver).peel_refs();
        if !copies(self.tcx, method, adjusted) {
            return None;
        }
        let copied = one_line(self.tcx, receiver.span, MAX_TEXT)?;
        let role = self.role(expr);
        let is_shared = matches!(from.kind(), ty::Ref(_, _, mutability) if mutability.is_not());
        let borrow = match (role == Role::StructBase, from == adjusted) {
            // The fields taken from it are all `Copy`, or the copy would not be only read.
            (true, true) => copied.clone(),
            (true, false) => format!("*{copied}"),
            (false, true) => format!("&{copied}"),
            (false, false) if is_shared && from.peel_refs() == adjusted => copied.clone(),
            // `to_vec` on an array.
            (false, false) if from.peel_refs().is_array() => format!("&{copied}[..]"),
            (false, false) => format!("&*{copied}"),
        };
        Some(Candidate {
            span: expr.span,
            borrow: (!copied.ends_with('…')).then_some(borrow),
            copied,
            role,
        })
    }

    fn role(&self, expr: &'tcx Expr<'tcx>) -> Role {
        match self.tcx.parent_hir_node(expr.hir_id) {
            Node::LetStmt(stmt) => match stmt.pat.kind {
                PatKind::Binding(_, _, name, None) => Role::Binding(name.as_str().to_owned()),
                _ => Role::Other,
            },
            Node::Expr(Expr {
                kind: ExprKind::Struct(_, _, StructTailExpr::Base(base)),
                ..
            }) if base.hir_id == expr.hir_id => Role::StructBase,
            _ => Role::Other,
        }
    }
}

/// Whether `method` of the standard library copies a receiver of type `ty` as it is.
fn copies<'tcx>(tcx: TyCtxt<'tcx>, method: DefId, ty: Ty<'tcx>) -> bool {
    if !matches!(
        tcx.crate_name(method.krate).as_str(),
        "core" | "alloc" | "std"
    ) {
        return false;
    }
    // Of the values that print themselves, only text is its own copy.
    tcx.item_name(method).as_str() != "to_string"
        || ty.is_str()
        || matches!(ty.kind(), ty::Adt(adt, _) if tcx.is_lang_item(adt.did(), LangItem::String))
}
