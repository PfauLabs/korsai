//! `duplicate-body` facts: a fingerprint of each production function's signature and body
//! that is equal for two copies written in different crates.
//!
//! A fingerprint is a hash tree over the HIR. Locals count by binding order, generic
//! parameters by index, and every path by the definition it resolves to, so a rename or a
//! different import gives the same value. The `near` value also drops literal values and sorts
//! the operands of commutative operators on primitive types.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::mem::discriminant;

use rustc_ast::LitKind;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, InferKind, Visitor};
use rustc_hir::{
    self as hir, AmbigArg, BinOpKind, BodyId, Expr, ExprField, ExprKind, FnRetTy, HirId,
    ImplicitSelfKind, PatExpr, PatExprKind, PatField, PatKind, QPath,
};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::Span;

use korsai::wire::{RawBodyHash, StableHash};

use crate::hir_util;
use crate::keys::{KeyBuilder, def_token, feed};
use crate::paths;

/// Fingerprints every production function with a body; impls of standard traits and
/// functions written by a macro are left out.
pub fn collect<'tcx>(tcx: TyCtxt<'tcx>, keys: &KeyBuilder<'_, 'tcx>) -> Vec<RawBodyHash> {
    let mut hashes = Vec::new();
    let mut def_tokens: HashMap<DefId, String> = HashMap::new();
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
        let body = tcx.hir_body_owned_by(owner);
        let abstract_self = abstract_self_tag(tcx, decl, body);
        let mut print = Fingerprint::new(tcx, tcx.typeck(owner), &mut def_tokens);
        for (index, input) in decl.inputs.iter().enumerate() {
            if index == 0
                && let Some(tag) = abstract_self
            {
                print.abstract_self_input(tag, input);
            } else {
                print.visit_ty_unambig(input);
            }
        }
        match decl.output {
            FnRetTy::Return(output) => print.visit_ty_unambig(output),
            FnRetTy::DefaultReturn(_) => print.tag("unit"),
        }
        print.visit_body(body);
        let (exact, near) = print.finish();
        hashes.push(RawBodyHash {
            item,
            exact,
            near,
            size: print.size,
        });
    }
    hashes
}

fn abstract_self_tag<'tcx>(
    tcx: TyCtxt<'tcx>,
    decl: &hir::FnDecl<'tcx>,
    body: &'tcx hir::Body<'tcx>,
) -> Option<&'static str> {
    let tag = match decl.implicit_self() {
        ImplicitSelfKind::RefImm => "&self",
        ImplicitSelfKind::RefMut => "&mut self",
        ImplicitSelfKind::Imm | ImplicitSelfKind::Mut => "self",
        ImplicitSelfKind::None => return None,
    };
    let PatKind::Binding(_, self_id, _, _) = body.params.first()?.pat.kind else {
        return None;
    };
    (!uses_local(tcx, body.value, self_id)).then_some(tag)
}

fn uses_local<'tcx>(tcx: TyCtxt<'tcx>, expr: &'tcx Expr<'tcx>, target: HirId) -> bool {
    struct LocalFinder<'tcx> {
        tcx: TyCtxt<'tcx>,
        target: HirId,
        found: bool,
    }

    impl<'tcx> Visitor<'tcx> for LocalFinder<'tcx> {
        type NestedFilter = nested_filter::OnlyBodies;

        fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
            self.tcx
        }

        fn visit_qpath(&mut self, qpath: &'tcx QPath<'tcx>, id: HirId, _span: Span) {
            if self.found {
                return;
            }
            if let QPath::Resolved(_, path) = qpath
                && path.res == Res::Local(self.target)
            {
                self.found = true;
                return;
            }
            intravisit::walk_qpath(self, qpath, id);
        }
    }

    let mut finder = LocalFinder {
        tcx,
        target,
        found: false,
    };
    finder.visit_expr(expr);
    finder.found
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

/// One node of the hash tree while its children are visited.
struct Frame {
    exact: StableHash,
    near: StableHash,
    children: Vec<(u64, u64)>,
    commutative: bool,
}

impl Frame {
    fn new() -> Frame {
        Frame {
            exact: StableHash::new(),
            near: StableHash::new(),
            children: Vec::new(),
            commutative: false,
        }
    }

    fn finish(mut self) -> (u64, u64) {
        let mut exact = self.exact;
        for &(child, _) in &self.children {
            exact = exact.bytes(&child.to_le_bytes());
        }
        if self.commutative && self.children.len() > 1 {
            self.children.sort_unstable_by_key(|&(_, near)| near);
        }
        let near = self.children.iter().fold(self.near, |hash, &(_, child)| {
            hash.bytes(&child.to_le_bytes())
        });
        (exact.finish(), near.finish())
    }
}

struct Fingerprint<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    def_tokens: &'a mut HashMap<DefId, String>,
    locals: HashMap<HirId, u32>,
    frames: Vec<Frame>,
    /// Distinct outermost macro call sites already counted toward `size`.
    macro_sites: HashSet<Span>,
    /// Expressions in the body (each macro invocation counted once, plus its handwritten args).
    size: u32,
}

impl<'a, 'tcx> Fingerprint<'a, 'tcx> {
    fn new(
        tcx: TyCtxt<'tcx>,
        typeck: &'tcx TypeckResults<'tcx>,
        def_tokens: &'a mut HashMap<DefId, String>,
    ) -> Fingerprint<'a, 'tcx> {
        Fingerprint {
            tcx,
            typeck,
            def_tokens,
            locals: HashMap::new(),
            frames: vec![Frame::new()],
            macro_sites: HashSet::new(),
            size: 0,
        }
    }

    fn finish(&mut self) -> (u64, u64) {
        self.frames.pop().map_or((0, 0), Frame::finish)
    }

    /// Hash an unused `&self`/`&mut self`/`self` receiver abstractly in `exact` so identical
    /// cross-crate trait impl methods match, while keeping concrete `Self` in `near` so distinct
    /// impls that only share literal-erased structure (e.g. `Command::examples`) do not collide.
    fn abstract_self_input(&mut self, tag: &str, input: &'tcx hir::Ty<'tcx>) {
        let mut exact_only = Frame::new();
        exact_only.exact = exact_only
            .exact
            .field(b"abstract_self")
            .field(tag.as_bytes());
        let (exact_h, _) = exact_only.finish();
        self.frames.push(Frame::new());
        self.visit_ty_unambig(input);
        let (_, near_h) = self.frames.pop().map_or((0, 0), Frame::finish);
        if let Some(frame) = self.frames.last_mut() {
            frame.children.push((exact_h, near_h));
        }
    }

    fn node(&mut self, visit: impl FnOnce(&mut Self)) {
        self.frames.push(Frame::new());
        visit(self);
        if let Some(frame) = self.frames.pop() {
            let hashes = frame.finish();
            if let Some(parent) = self.frames.last_mut() {
                parent.children.push(hashes);
            }
        }
    }

    fn top(&mut self) -> Option<&mut Frame> {
        self.frames.last_mut()
    }

    /// Adds `value` to both hashes of the current node.
    fn tag(&mut self, value: impl Hash) {
        if let Some(frame) = self.top() {
            frame.exact = feed(frame.exact, &value);
            frame.near = feed(frame.near, &value);
        }
    }

    fn text(&mut self, text: &str) {
        if let Some(frame) = self.top() {
            frame.exact = frame.exact.field(text.as_bytes());
            frame.near = frame.near.field(text.as_bytes());
        }
    }

    /// Adds a literal's value to the exact hash only.
    fn literal(&mut self, lit: &LitKind) {
        let Some(frame) = self.top() else {
            return;
        };
        let exact = frame.exact;
        frame.exact = match *lit {
            LitKind::Str(symbol, _) | LitKind::Float(symbol, _) => {
                exact.field(symbol.as_str().as_bytes())
            }
            LitKind::ByteStr(symbol, _) | LitKind::CStr(symbol, _) => {
                exact.field(symbol.as_byte_str())
            }
            LitKind::Byte(byte) => exact.bytes(&[byte]),
            LitKind::Char(char) => exact.bytes(&u32::from(char).to_le_bytes()),
            LitKind::Int(value, _) => exact.bytes(&value.get().to_le_bytes()),
            LitKind::Bool(value) => exact.bytes(&[u8::from(value)]),
            LitKind::Err(_) => exact,
        };
    }

    fn def(&mut self, did: DefId) {
        let token = self
            .def_tokens
            .entry(did)
            .or_insert_with(|| def_token(self.tcx, did));
        if let Some(frame) = self.frames.last_mut() {
            frame.exact = frame.exact.field(token.as_bytes());
            frame.near = frame.near.field(token.as_bytes());
        }
    }

    fn res(&mut self, res: Res) {
        self.tag(discriminant(&res));
        match res {
            Res::Local(id) => match self.locals.get(&id).copied() {
                Some(index) => self.tag(index),
                None => self.text("upvar"),
            },
            Res::Def(DefKind::TyParam | DefKind::ConstParam, did) => {
                let index = self.tcx.opt_parent(did).and_then(|owner| {
                    self.tcx
                        .generics_of(owner)
                        .param_def_id_to_index(self.tcx, did)
                });
                self.tag(index);
            }
            Res::Def(_, did) => self.def(did),
            Res::SelfTyAlias { alias_to, .. } | Res::SelfCtor(alias_to) => {
                let self_ty = self
                    .tcx
                    .type_of(alias_to)
                    .instantiate_identity()
                    .skip_normalization();
                if let ty::Adt(adt, _) = self_ty.kind() {
                    self.def(adt.did());
                }
            }
            Res::PrimTy(prim) => self.text(prim.name_str()),
            _ => {}
        }
    }

    /// `a + b` and `a == b` on numbers, `bool` and `char`, whose operands may swap.
    fn commutative(&self, op: BinOpKind, lhs: &Expr<'_>, rhs: &Expr<'_>) -> bool {
        matches!(
            op,
            BinOpKind::Add
                | BinOpKind::Mul
                | BinOpKind::BitAnd
                | BinOpKind::BitOr
                | BinOpKind::BitXor
                | BinOpKind::Eq
                | BinOpKind::Ne
        ) && [lhs, rhs].into_iter().all(|operand| {
            self.typeck
                .expr_ty_opt(operand)
                .is_some_and(ty::Ty::is_primitive)
        })
    }
}

impl<'tcx> Visitor<'tcx> for Fingerprint<'_, 'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    /// Constants in types and `const` blocks have type-check results of their own.
    fn visit_nested_body(&mut self, id: BodyId) {
        hir_util::visit_nested_body(self, self.tcx, id, |v| &mut v.typeck);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if !expr.span.from_expansion() || self.macro_sites.insert(expr.span.source_callsite()) {
            self.size = self.size.saturating_add(1);
        }
        self.node(|print| {
            print.tag(discriminant(&expr.kind));
            match expr.kind {
                ExprKind::Lit(lit) => print.literal(&lit.node),
                ExprKind::Binary(op, lhs, rhs) => {
                    print.tag(discriminant(&op.node));
                    if print.commutative(op.node, lhs, rhs)
                        && let Some(frame) = print.top()
                    {
                        frame.commutative = true;
                    }
                }
                ExprKind::Unary(op, _) => print.tag(discriminant(&op)),
                ExprKind::AssignOp(op, ..) => print.tag(discriminant(&op.node)),
                ExprKind::AddrOf(kind, mutability, _) => {
                    print.tag(discriminant(&kind));
                    print.tag(discriminant(&mutability));
                }
                ExprKind::Field(_, ident) => print.text(ident.as_str()),
                ExprKind::MethodCall(segment, ..) => {
                    match print.typeck.type_dependent_def_id(expr.hir_id) {
                        Some(did) => print.def(did),
                        None => print.text(segment.ident.as_str()),
                    }
                }
                ExprKind::Closure(closure) => print.tag(discriminant(&closure.capture_clause)),
                _ => {}
            }
            intravisit::walk_expr(print, expr);
        });
    }

    fn visit_expr_field(&mut self, field: &'tcx ExprField<'tcx>) {
        self.node(|print| {
            print.text(field.ident.as_str());
            print.visit_expr(field.expr);
        });
    }

    fn visit_pat(&mut self, pat: &'tcx hir::Pat<'tcx>) {
        self.node(|print| {
            print.tag(discriminant(&pat.kind));
            if let PatKind::Binding(mode, id, _, _) = pat.kind {
                let index = u32::try_from(print.locals.len()).unwrap_or(u32::MAX);
                print.locals.insert(id, index);
                print.tag(index);
                print.tag(discriminant(&mode.0));
                print.tag(discriminant(&mode.1));
            }
            intravisit::walk_pat(print, pat);
        });
    }

    fn visit_pat_field(&mut self, field: &'tcx PatField<'tcx>) {
        self.node(|print| {
            print.text(field.ident.as_str());
            print.visit_pat(field.pat);
        });
    }

    fn visit_pat_expr(&mut self, expr: &'tcx PatExpr<'tcx>) {
        self.node(|print| {
            print.tag(discriminant(&expr.kind));
            if let PatExprKind::Lit { lit, negated } = expr.kind {
                print.tag(negated);
                print.literal(&lit.node);
            }
            intravisit::walk_pat_expr(print, expr);
        });
    }

    fn visit_stmt(&mut self, stmt: &'tcx hir::Stmt<'tcx>) {
        self.node(|print| {
            print.tag(discriminant(&stmt.kind));
            intravisit::walk_stmt(print, stmt);
        });
    }

    fn visit_block(&mut self, block: &'tcx hir::Block<'tcx>) {
        self.node(|print| {
            print.tag(discriminant(&block.rules));
            print.tag(block.expr.is_some());
            intravisit::walk_block(print, block);
        });
    }

    fn visit_ty(&mut self, ty: &'tcx hir::Ty<'tcx, AmbigArg>) {
        self.node(|print| {
            print.tag(discriminant(&ty.kind));
            if let hir::TyKind::Ref(_, _, mutability) = ty.kind {
                print.tag(discriminant(&mutability));
            }
            intravisit::walk_ty(print, ty);
        });
    }

    fn visit_infer(&mut self, _id: HirId, _span: Span, _kind: InferKind<'tcx>) {
        self.node(|print| print.text("infer"));
    }

    fn visit_qpath(&mut self, qpath: &'tcx QPath<'tcx>, id: HirId, _span: Span) {
        self.node(|print| {
            let res = print.typeck.qpath_res(qpath, id);
            print.res(res);
            if let (QPath::TypeRelative(_, segment), Res::Err) = (qpath, res) {
                print.text(segment.ident.as_str());
            }
            intravisit::walk_qpath(print, qpath, id);
        });
    }
}
