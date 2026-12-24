//! Builds the tree of a function from its HIR.

use std::collections::{HashMap, HashSet};
use std::iter::zip;
use std::mem::discriminant;

use rustc_ast::{InlineAsmTemplatePiece, LitKind};
use rustc_hir as hir;
use rustc_hir::def::{CtorKind, DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    BorrowKind, ExprKind, HirId, LoopSource, MatchSource, PatExprKind, PatKind, QPath, StmtKind,
};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{ExpnKind, Span};

use korsai::wire::{CodeKind, DROPS_TEMPORARY, DROPS_VALUE, SILENT_BORROW, StableHash};

use super::tree::{LabelId, Labels, NO_TYPE, Tree};
use super::{Hir, from_macro};
use super::{items, lifetimes, normalize};
use crate::hir_util;
use crate::keys::feed;

/// Longer literals are told apart by a hash.
const LITERAL_TEXT: usize = 120;

pub(super) struct Builder<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    owner: LocalDefId,
    typeck: &'tcx TypeckResults<'tcx>,
    labels: &'a mut Labels<'tcx>,
    locals: HashMap<HirId, u32>,
    /// How many locals there are so far.
    count: u32,
    loops: Vec<HirId>,
}

impl<'a, 'tcx> Builder<'a, 'tcx> {
    pub fn new(tcx: TyCtxt<'tcx>, owner: LocalDefId, labels: &'a mut Labels<'tcx>) -> Self {
        labels.enter(owner);
        Self {
            tcx,
            owner,
            typeck: tcx.typeck(owner),
            labels,
            locals: HashMap::new(),
            count: 0,
            loops: Vec::new(),
        }
    }

    /// The tree of the function, and whether it is `async`, which `#[async_trait]` hides.
    pub fn function(mut self) -> (Tree, bool) {
        let body = self.tcx.hir_body_owned_by(self.owner);
        let span = self.tcx.def_span(self.owner);
        let mut kids: Vec<Tree> = body
            .params
            .iter()
            .map(|param| self.pat(param.pat))
            .collect();
        let written = self.async_body(body.value, &mut kids);
        let sig = self
            .tcx
            .fn_sig(self.owner)
            .instantiate_identity()
            .skip_normalization();
        let (code, output) = written.unwrap_or_else(|| (body.value, sig.skip_binder().output()));
        kids.push(self.expr(code));
        let ty = self.labels.ty(output);
        let ties = lifetimes::ties(self.tcx, self.owner);
        let label = self.labels.id(CodeKind::Function, &ties);
        (Tree::new(label, ty, span, kids), written.is_some())
    }

    /// The code that the author of an async function wrote, and the type it gives. The compiler
    /// moves the parameters of an `async fn` into a future first, and so does `#[async_trait]`,
    /// into a boxed one.
    fn async_body(
        &mut self,
        value: Hir<'tcx>,
        params: &mut [Tree],
    ) -> Option<(Hir<'tcx>, Ty<'tcx>)> {
        let future = match value.kind {
            ExprKind::Block(
                hir::Block {
                    stmts: [],
                    expr: Some(inner),
                    ..
                },
                None,
            ) => {
                return self.async_body(inner, params);
            }
            ExprKind::Call(_, [boxed]) => boxed,
            _ => value,
        };
        let ExprKind::Closure(closure) = future.kind else {
            return None;
        };
        let hir::ClosureKind::Coroutine(hir::CoroutineKind::Desugared(
            hir::CoroutineDesugaring::Async,
            source,
        )) = closure.kind
        else {
            return None;
        };
        let ty::Coroutine(_, args) = self.typeck.expr_ty(future).kind() else {
            return None;
        };
        let output = args.as_coroutine().return_ty();
        let from_attribute = source != hir::CoroutineSource::Fn;
        let ExprKind::Block(block, _) = self.tcx.hir_body(closure.body).value.kind else {
            return None;
        };
        let mut written = if from_attribute { None } else { block.expr };
        for stmt in block.stmts {
            let StmtKind::Let(hir::LetStmt {
                pat,
                init: Some(init),
                ..
            }) = stmt.kind
            else {
                continue;
            };
            if from_attribute
                && from_macro(stmt.span)
                && let ExprKind::Block(..) = init.kind
                && !from_macro(init.span)
            {
                written = Some(init);
                continue;
            }
            let ExprKind::Path(QPath::Resolved(None, path)) = init.kind else {
                continue;
            };
            if let Res::Local(id) = path.res
                && let Some(&from) = self.locals.get(&id)
            {
                self.moved_param(pat, from, params);
            }
        }
        written.map(|written| (written, output))
    }

    /// `pat` takes the value of the parameter `from`.
    fn moved_param(&mut self, pat: &'tcx hir::Pat<'tcx>, from: u32, params: &mut [Tree]) {
        if let PatKind::Binding(_, id, _, None) = pat.kind {
            self.locals.insert(id, from);
            return;
        }
        let slot = params
            .iter()
            .position(|param| param.kids.iter().any(|kid| kid.local == Some(from)));
        let pattern = self.pat(pat);
        if let Some(param) = slot.and_then(|slot| params.get_mut(slot)) {
            *param = pattern;
        }
    }

    fn ty_label(&mut self, ty: Option<Ty<'tcx>>) -> LabelId {
        ty.map_or(NO_TYPE, |ty| self.labels.ty(ty))
    }

    fn node(&mut self, kind: CodeKind, text: &str, expr: Hir<'tcx>, kids: Vec<Tree>) -> Tree {
        let label = self.labels.id(kind, text);
        let ty = self.ty_label(self.typeck.expr_ty_opt(expr));
        Tree::new(label, ty, expr.span, kids)
    }

    fn exprs(&mut self, exprs: &'tcx [hir::Expr<'tcx>]) -> Vec<Tree> {
        exprs.iter().map(|expr| self.given(expr)).collect()
    }

    fn expr(&mut self, expr: Hir<'tcx>) -> Tree {
        if let ExprKind::DropTemps(inner) = expr.kind {
            return self.expr(inner);
        }
        if from_macro(expr.span) {
            let ty = self.ty_label(self.typeck.expr_ty_opt(expr));
            return self.macro_call(expr.span, ty, |inside| inside.visit_expr(expr));
        }
        self.plain_expr(expr)
    }

    fn plain_expr(&mut self, expr: Hir<'tcx>) -> Tree {
        match expr.kind {
            ExprKind::Lit(lit) => {
                let text = literal_text(&lit.node);
                self.node(CodeKind::Literal, &text, expr, Vec::new())
            }
            ExprKind::Path(ref qpath) => self.path(expr, qpath),
            ExprKind::Call(callee, args) => self.call(expr, callee, args),
            ExprKind::MethodCall(segment, receiver, args, _) => {
                let mut kids = vec![self.receiver(receiver)];
                kids.extend(self.exprs(args));
                if let Some(did) = self.typeck.type_dependent_def_id(expr.hir_id) {
                    kids.extend(self.type_arguments(did, expr.hir_id, segment, None));
                    let text = self.token(did);
                    self.node(CodeKind::Call, &text, expr, kids)
                } else {
                    self.node(CodeKind::Other, segment.ident.as_str(), expr, kids)
                }
            }
            ExprKind::Struct(qpath, fields, tail) => self.struct_literal(expr, qpath, fields, tail),
            ExprKind::Field(base, name) => {
                let owner = self.typeck.expr_ty_adjusted(base).peel_refs();
                let text = match owner.kind() {
                    ty::Adt(adt, _) => format!("{}.{name}", self.token(adt.did())),
                    _ => format!(".{name}"),
                };
                let kids = vec![self.operand(base)];
                self.node(CodeKind::Field, &text, expr, kids)
            }
            ExprKind::Index(base, index, _) => {
                let kids = vec![self.operand(base), self.operand(index)];
                self.node(CodeKind::Index, "", expr, kids)
            }
            ExprKind::Unary(op, operand) => {
                let kids = vec![self.operand(operand)];
                self.node(CodeKind::Unary, op.as_str(), expr, kids)
            }
            ExprKind::Binary(op, left, right) => {
                let kids = vec![self.operand(left), self.operand(right)];
                self.node(CodeKind::Binary, op.node.as_str(), expr, kids)
            }
            ExprKind::Assign(target, value, _) => {
                let kids = vec![self.operand(target), self.operand(value)];
                self.node(CodeKind::Assign, "", expr, kids)
            }
            ExprKind::AssignOp(op, target, value) => {
                let kids = vec![self.operand(target), self.operand(value)];
                self.node(CodeKind::AssignOp, op.node.as_str(), expr, kids)
            }
            ExprKind::AddrOf(kind, mutability, inner) => {
                let kids = vec![self.operand(inner)];
                let raw = if matches!(kind, BorrowKind::Ref) {
                    ""
                } else {
                    "raw "
                };
                let text = format!("&{raw}{}", mutability.prefix_str());
                self.node(CodeKind::Borrow, text.trim_end(), expr, kids)
            }
            ExprKind::Cast(inner, _) => {
                let kids = vec![self.operand(inner)];
                self.node(CodeKind::Cast, "", expr, kids)
            }
            ExprKind::Tup(parts) => {
                let kids = self.exprs(parts);
                self.node(CodeKind::Sequence, "()", expr, kids)
            }
            ExprKind::Array(parts) => {
                let kids = self.exprs(parts);
                self.node(CodeKind::Sequence, "[]", expr, kids)
            }
            ExprKind::Repeat(value, _) => {
                let kids = vec![self.operand(value)];
                self.node(CodeKind::Sequence, "[;]", expr, kids)
            }
            ExprKind::Closure(closure) => self.closure(expr, closure),
            ExprKind::ConstBlock(block) => {
                let outer = self.typeck;
                self.typeck = self.tcx.typeck_body(block.body);
                let kids = vec![self.expr(self.tcx.hir_body(block.body).value)];
                self.typeck = outer;
                self.node(CodeKind::Other, "const", expr, kids)
            }
            _ => self.control(expr),
        }
    }

    /// Branches, loops, blocks and jumps.
    fn control(&mut self, expr: Hir<'tcx>) -> Tree {
        match expr.kind {
            ExprKind::If(condition, then, otherwise) => {
                let mut kids = vec![self.expr(condition), self.expr(then)];
                kids.extend(otherwise.map(|otherwise| self.expr(otherwise)));
                let tree = self.node(CodeKind::If, "", expr, kids);
                normalize::conditional(self.labels, tree)
            }
            ExprKind::Let(condition) => {
                let value = self.operand(condition.init);
                let kids = vec![self.pat(condition.pat), value];
                self.node(CodeKind::LetCondition, "", expr, kids)
            }
            ExprKind::Match(scrutinee, arms, source) => {
                self.match_expr(expr, scrutinee, arms, source)
            }
            ExprKind::Loop(block, _, source, _) => {
                self.loops.push(expr.hir_id);
                let tree = if source == LoopSource::While
                    && let Some(inner) = block.expr
                    && let ExprKind::If(condition, then, _) = inner.kind
                {
                    let kids = vec![self.expr(condition), self.expr(then)];
                    self.node(CodeKind::While, "", expr, kids)
                } else {
                    let kids = vec![self.block(block)];
                    self.node(CodeKind::Loop, "", expr, kids)
                };
                self.loops.pop();
                tree
            }
            ExprKind::Block(block, label) => {
                if label.is_some() {
                    self.loops.push(expr.hir_id);
                }
                let mut tree = self.block(block);
                tree.ty = self.ty_label(self.typeck.expr_ty_opt(expr));
                if label.is_some() {
                    self.loops.pop();
                    return self.node(CodeKind::Loop, "labeled", expr, vec![tree]);
                }
                if matches!(block.rules, hir::BlockCheckMode::UnsafeBlock(_)) {
                    return self.node(CodeKind::Unsafe, "", expr, vec![tree]);
                }
                tree
            }
            ExprKind::Break(to, value) => {
                let text = self.loop_depth(to);
                let kids = value.map(|value| self.expr(value)).into_iter().collect();
                self.node(CodeKind::Break, &text, expr, kids)
            }
            ExprKind::Continue(to) => {
                let text = self.loop_depth(to);
                self.node(CodeKind::Continue, &text, expr, Vec::new())
            }
            ExprKind::Ret(value) => {
                let kids = value.map(|value| self.expr(value)).into_iter().collect();
                self.node(CodeKind::Return, "", expr, kids)
            }
            ExprKind::Type(inner, _) | ExprKind::Use(inner, _) => self.expr(inner),
            _ => {
                let mut inside = Inside::new(self);
                intravisit::walk_expr(&mut inside, expr);
                let (hash, kids) = inside.finish();
                let text = format!("{:?}#{hash:x}", discriminant(&expr.kind));
                self.node(CodeKind::Other, &text, expr, kids)
            }
        }
    }

    /// How many loops of the function lie between a jump and the loop it leaves.
    fn loop_depth(&self, to: hir::Destination) -> String {
        let depth = to
            .target_id
            .ok()
            .and_then(|target| self.loops.iter().rev().position(|&id| id == target));
        depth.map_or_else(|| "?".to_owned(), |depth| depth.to_string())
    }

    fn token(&mut self, did: DefId) -> String {
        if did == self.owner.to_def_id() {
            return "~itself".to_owned();
        }
        // Copies can call their generic parameters what they like.
        if matches!(
            self.tcx.def_kind(did),
            DefKind::TyParam | DefKind::ConstParam
        ) {
            let generics = self.tcx.generics_of(self.tcx.parent(did));
            if let Some(index) = generics.param_def_id_to_index(self.tcx, did) {
                return format!("${index}");
            }
        }
        let token = self.labels.token(did).to_owned();
        // An item inside the function is another one in each copy.
        if did.is_local() && self.tcx.is_descendant_of(did, self.owner.to_def_id()) {
            let owner = self.labels.token(self.owner.to_def_id());
            if let Some(rest) = token.strip_prefix(owner) {
                return format!("~{rest}");
            }
        }
        token
    }

    fn path(&mut self, expr: Hir<'tcx>, qpath: &'tcx QPath<'tcx>) -> Tree {
        let res = self.typeck.qpath_res(qpath, expr.hir_id);
        let (kind, text) = match res {
            Res::Local(id) => {
                if let Some(&local) = self.locals.get(&id) {
                    let mut tree = self.node(CodeKind::Local, "", expr, Vec::new());
                    tree.local = Some(local);
                    return tree;
                }
                (CodeKind::Other, "local".to_owned())
            }
            Res::Def(DefKind::Fn | DefKind::AssocFn, did) => {
                (CodeKind::FunctionPath, self.token(did))
            }
            Res::Def(DefKind::Ctor(..), did) => (CodeKind::Build, self.token(self.tcx.parent(did))),
            Res::SelfCtor(alias) => (CodeKind::Build, self.self_type(alias)),
            Res::Def(_, did) => (CodeKind::Constant, self.token(did)),
            _ => (CodeKind::Other, format!("{:?}", discriminant(&res))),
        };
        let kids = match res.opt_def_id() {
            Some(did) if kind != CodeKind::Build => self.path_types(qpath, did, expr.hir_id),
            _ => Vec::new(),
        };
        self.node(kind, &text, expr, kids)
    }

    fn self_type(&mut self, alias: DefId) -> String {
        let ty = self
            .tcx
            .type_of(alias)
            .instantiate_identity()
            .skip_normalization();
        match ty.kind() {
            ty::Adt(adt, _) => self.token(adt.did()),
            _ => ty.to_string(),
        }
    }

    fn path_types(&mut self, qpath: &'tcx QPath<'tcx>, did: DefId, id: HirId) -> Vec<Tree> {
        let (before, last) = match qpath {
            QPath::Resolved(_, path) => match path.segments {
                [.., before, last] => (Some(before), last),
                [last] => (None, last),
                [] => return Vec::new(),
            },
            QPath::TypeRelative(ty, last) => match ty.kind {
                hir::TyKind::Path(QPath::Resolved(_, path)) => (path.segments.last(), *last),
                _ => (None, *last),
            },
        };
        let is_written = before.is_some_and(|segment| {
            let mut args = segment.args().args.iter();
            args.any(|arg| !matches!(arg, hir::GenericArg::Lifetime(_)))
        });
        self.type_arguments(did, id, last, Some(is_written))
    }

    /// The generic arguments of `did` that the types of the code around it need not show: those
    /// that are written, those that its signature does not have, and for a path the `Self` type of
    /// a trait's item. `last` is the segment with its name, and `path` says of a path whether the
    /// arguments of its impl or trait are written.
    fn type_arguments(
        &mut self,
        did: DefId,
        id: HirId,
        last: &hir::PathSegment<'tcx>,
        path: Option<bool>,
    ) -> Vec<Tree> {
        let args = self.typeck.node_args(id);
        if args.iter().all(|arg| arg.as_region().is_some()) {
            return Vec::new();
        }
        let generics = self.tcx.generics_of(did);
        let (parents, own) = args.as_slice().split_at(generics.parent_count);
        let shown = self.signature_params(did);
        // An item of the impl that this function is in, for the same type.
        let is_same_impl = zip(0_u32.., parents)
            .all(|(at, arg)| arg.as_region().is_some() || param_index(*arg) == Some(at));
        let is_of_trait = path.is_some() && self.tcx.trait_of_assoc(did).is_some();
        let mut written = last
            .args()
            .args
            .iter()
            .filter(|arg| !matches!(arg, hir::GenericArg::Lifetime(_)));
        let mut hidden = Vec::new();
        for (at, &arg) in zip(0_u32.., parents) {
            let is_shown = is_same_impl || shown.contains(&at);
            if (at == 0 && is_of_trait) || path == Some(true) || !is_shown {
                hidden.push(arg);
            }
        }
        for (param, &arg) in zip(&generics.own_params, own) {
            if arg.as_region().is_some() {
                continue;
            }
            let is_written = written
                .next()
                .is_some_and(|arg| !matches!(arg, hir::GenericArg::Infer(_)));
            if is_written || !shown.contains(&param.index) {
                hidden.push(arg);
            }
        }
        hidden
            .into_iter()
            .filter_map(|arg| self.type_argument(arg, last.ident.span))
            .collect()
    }

    /// The generic parameters that the types of a function's parameters and result, or the type
    /// of a constant, determine.
    fn signature_params(&self, did: DefId) -> HashSet<u32> {
        let types = if self.tcx.def_kind(did).is_fn_like() {
            let signature = self.tcx.fn_sig(did).instantiate_identity();
            signature
                .skip_normalization()
                .skip_binder()
                .inputs_and_output
                .to_vec()
        } else {
            let ty = self.tcx.type_of(did).instantiate_identity();
            vec![ty.skip_normalization()]
        };
        let mut found = HashSet::new();
        for ty in types {
            let mut parts = ty.walk();
            while let Some(part) = parts.next() {
                // `T::Item` can be the same for two types.
                if part
                    .as_type()
                    .is_some_and(|ty| matches!(ty.kind(), ty::Alias(..)))
                {
                    parts.skip_current_subtree();
                }
                found.extend(param_index(part));
            }
        }
        found
    }

    fn type_argument(&mut self, arg: ty::GenericArg<'tcx>, span: Span) -> Option<Tree> {
        let (text, ty) = if let Some(ty) = arg.as_type() {
            (String::new(), self.labels.ty(ty))
        } else {
            (self.labels.const_text(arg.as_const()?), NO_TYPE)
        };
        let label = self.labels.id(CodeKind::TypeArgument, &text);
        Some(Tree::new(label, ty, span, Vec::new()))
    }

    fn call(&mut self, expr: Hir<'tcx>, callee: Hir<'tcx>, args: &'tcx [hir::Expr<'tcx>]) -> Tree {
        let target = self.expr(callee);
        let kind = match self.labels.kind(target.label) {
            CodeKind::FunctionPath => CodeKind::Call,
            CodeKind::Build => CodeKind::Build,
            _ => {
                let mut kids = vec![target];
                kids.extend(self.exprs(args));
                return self.node(CodeKind::CallValue, "", expr, kids);
            }
        };
        let text = self.labels.text(target.label).to_owned();
        let mut kids = self.exprs(args);
        // `Type::method(&value)` is `value.method()`.
        if kind == CodeKind::Call
            && let Some(first) = kids.first_mut()
            && self.takes_self(callee)
            && self.labels.kind(first.label) == CodeKind::Borrow
            && let Some(borrowed) = first.kids.pop()
        {
            *first = if self.labels.text(first.label) == "&mut" {
                self.silent_borrow(borrowed)
            } else {
                borrowed
            };
        }
        kids.extend(target.kids);
        self.node(kind, &text, expr, kids)
    }

    fn operand(&mut self, expr: Hir<'tcx>) -> Tree {
        let tree = self.expr(expr);
        if matches!(expr.kind, ExprKind::Block(..)) {
            normalize::braced(self.labels, tree)
        } else {
            tree
        }
    }

    /// What a call gets, with the type it gets it as when it borrows a `&mut` for reading only.
    fn given(&mut self, expr: Hir<'tcx>) -> Tree {
        let mut tree = self.operand(expr);
        let is_exclusive =
            |ty: Ty<'tcx>| matches!(ty.kind(), ty::Ref(_, _, mutability) if mutability.is_mut());
        if let (Some(from), Some(to)) = (
            self.typeck.expr_ty_opt(expr),
            self.typeck.expr_ty_adjusted_opt(expr),
        ) && is_exclusive(from)
            && to.is_ref()
            && !is_exclusive(to)
        {
            tree.ty = self.ty_label(Some(to));
        }
        tree
    }

    /// The receiver of a method, under a silent `&mut` when the method writes to it.
    fn receiver(&mut self, receiver: Hir<'tcx>) -> Tree {
        let tree = self.given(receiver);
        let writes = self.typeck.expr_adjustments(receiver).iter().any(|step| {
            matches!(
                step.kind,
                ty::adjustment::Adjust::Borrow(ty::adjustment::AutoBorrow::Ref(
                    ty::adjustment::AutoBorrowMutability::Mut { .. }
                ))
            )
        });
        if writes {
            self.silent_borrow(tree)
        } else {
            tree
        }
    }

    fn silent_borrow(&mut self, tree: Tree) -> Tree {
        let label = self.labels.id(CodeKind::Borrow, SILENT_BORROW);
        Tree {
            label,
            ty: tree.ty,
            local: None,
            span: tree.span,
            kids: vec![tree],
        }
    }

    fn takes_self(&self, callee: Hir<'tcx>) -> bool {
        let ExprKind::Path(ref qpath) = callee.kind else {
            return false;
        };
        self.typeck
            .qpath_res(qpath, callee.hir_id)
            .opt_def_id()
            .and_then(|did| self.tcx.opt_associated_item(did))
            .is_some_and(|item| item.is_method())
    }

    fn struct_literal(
        &mut self,
        expr: Hir<'tcx>,
        qpath: &'tcx QPath<'tcx>,
        fields: &'tcx [hir::ExprField<'tcx>],
        tail: hir::StructTailExpr<'tcx>,
    ) -> Tree {
        let text = match self.typeck.qpath_res(qpath, expr.hir_id) {
            Res::Def(DefKind::Variant, did) => self.token(did),
            _ => match self.typeck.expr_ty(expr).kind() {
                ty::Adt(adt, _) => self.token(adt.did()),
                _ => String::new(),
            },
        };
        let mut kids: Vec<Tree> = fields
            .iter()
            .map(|field| {
                let value = self.operand(field.expr);
                let label = self.labels.id(CodeKind::FieldInit, field.ident.as_str());
                Tree::new(label, NO_TYPE, field.span, vec![value])
            })
            .collect();
        if let hir::StructTailExpr::Base(base) = tail {
            let value = self.expr(base);
            let label = self.labels.id(CodeKind::FieldInit, "..");
            kids.push(Tree::new(label, NO_TYPE, base.span, vec![value]));
        }
        self.node(CodeKind::Build, &text, expr, kids)
    }

    fn closure(&mut self, expr: Hir<'tcx>, closure: &'tcx hir::Closure<'tcx>) -> Tree {
        let body = self.tcx.hir_body(closure.body);
        let loops = std::mem::take(&mut self.loops);
        let mut kids: Vec<Tree> = body
            .params
            .iter()
            .map(|param| self.pat(param.pat))
            .collect();
        kids.push(self.expr(body.value));
        self.loops = loops;
        let moves = if matches!(closure.capture_clause, hir::CaptureBy::Value { .. }) {
            "move "
        } else {
            ""
        };
        let kind = match closure.kind {
            hir::ClosureKind::Closure => "closure".to_owned(),
            hir::ClosureKind::Coroutine(_) | hir::ClosureKind::CoroutineClosure(_)
                if hir_util::is_async_closure(closure.kind) =>
            {
                kids.drain(..kids.len() - 1);
                "async".to_owned()
            }
            _ => "other".to_owned(),
        };
        self.node(CodeKind::Closure, &format!("{moves}{kind}"), expr, kids)
    }

    fn block(&mut self, block: &'tcx hir::Block<'tcx>) -> Tree {
        let mut kids: Vec<Tree> = block
            .stmts
            .iter()
            .filter_map(|stmt| self.stmt(stmt))
            .collect();
        kids.extend(block.expr.map(|expr| self.expr(expr)));
        let label = self.labels.id(CodeKind::Block, "");
        let ty = self.ty_label(self.typeck.node_type_opt(block.hir_id));
        let tree = Tree::new(label, ty, block.span, kids);
        normalize::block(self.labels, tree)
    }

    fn stmt(&mut self, stmt: &'tcx hir::Stmt<'tcx>) -> Option<Tree> {
        if from_macro(stmt.span) {
            return Some(self.macro_call(stmt.span, NO_TYPE, |inside| inside.visit_stmt(stmt)));
        }
        match stmt.kind {
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => Some(self.expr(expr)),
            StmtKind::Let(local) => {
                let value = local.init.map(|init| self.expr(init));
                // What happens at the end of the statement, and at the end of the block.
                let drops = value.as_ref().map_or("", |value| {
                    if normalize::holds_temporary(self.labels, value) {
                        DROPS_TEMPORARY
                    } else if self.labels.is_dropped(value.ty) {
                        DROPS_VALUE
                    } else {
                        ""
                    }
                });
                let mut kids = vec![self.pat(local.pat)];
                kids.extend(value);
                let kind = if let Some(otherwise) = local.els {
                    let otherwise = self.block(otherwise);
                    kids.push(otherwise);
                    CodeKind::LetElse
                } else {
                    CodeKind::Let
                };
                let label = self.labels.id(kind, drops);
                Some(Tree::new(label, NO_TYPE, stmt.span, kids))
            }
            StmtKind::Item(id) => {
                let item = self.tcx.hir_item(id);
                if matches!(item.kind, hir::ItemKind::Use(..)) {
                    return None;
                }
                let hash = self.item_hash(item, item.span);
                // A copy of the function would have a state of its own here.
                let state = if items::is_state(self.tcx, item) {
                    "state "
                } else {
                    ""
                };
                let name = item
                    .kind
                    .ident()
                    .map_or_else(String::new, |name| name.to_string());
                let text = format!(
                    "{state}{} {name}#{hash:x}",
                    self.tcx.def_descr(item.owner_id.to_def_id())
                );
                let label = self.labels.id(CodeKind::Item, &text);
                Some(Tree::new(label, NO_TYPE, item.span, Vec::new()))
            }
        }
    }

    /// A hash of the item as written at `span` and of what its names stand for.
    fn item_hash(&mut self, item: &'tcx hir::Item<'tcx>, span: Span) -> u64 {
        let text = source(self.tcx, span);
        let mut hash = StableHash::new().field(text.as_bytes());
        for name in items::names(self.tcx, self.typeck, item) {
            let token = name.map_or_else(String::new, |did| self.token(did));
            hash = hash.field(token.as_bytes());
        }
        hash.finish()
    }

    fn match_expr(
        &mut self,
        expr: Hir<'tcx>,
        scrutinee: Hir<'tcx>,
        arms: &'tcx [hir::Arm<'tcx>],
        source: MatchSource,
    ) -> Tree {
        let desugared = match (source, scrutinee.kind) {
            (MatchSource::TryDesugar(_), ExprKind::Call(_, [value])) => {
                Some((CodeKind::Try, value))
            }
            (MatchSource::AwaitDesugar, ExprKind::Call(_, [value])) => {
                Some((CodeKind::Await, value))
            }
            _ => None,
        };
        if let Some((kind, value)) = desugared {
            let kids = vec![self.operand(value)];
            return self.node(kind, "", expr, kids);
        }
        if matches!(source, MatchSource::ForLoopDesugar)
            && let ExprKind::Call(_, [iterated]) = scrutinee.kind
            && let [arm] = arms
            && let ExprKind::Loop(block, ..) = arm.body.kind
            && let Some((pat, body)) = for_parts(block)
        {
            let iterated = self.operand(iterated);
            self.loops.push(arm.body.hir_id);
            let kids = vec![self.pat(pat), iterated, self.expr(body)];
            self.loops.pop();
            return self.node(CodeKind::For, "", expr, kids);
        }
        let mut kids = vec![self.operand(scrutinee)];
        for arm in arms {
            let mut parts = vec![self.pat(arm.pat)];
            parts.extend(arm.guard.map(|guard| self.expr(guard)));
            parts.push(self.expr(arm.body));
            let text = if arm.guard.is_some() { "if" } else { "" };
            let label = self.labels.id(CodeKind::Arm, text);
            kids.push(Tree::new(label, NO_TYPE, arm.span, parts));
        }
        self.node(CodeKind::Match, "", expr, kids)
    }

    fn pat(&mut self, pat: &'tcx hir::Pat<'tcx>) -> Tree {
        if from_macro(pat.span) {
            let ty = self.ty_label(self.typeck.node_type_opt(pat.hir_id));
            return self.macro_call(pat.span, ty, |inside| inside.visit_pat(pat));
        }
        let (text, kids) = match pat.kind {
            PatKind::Wild => ("_".to_owned(), Vec::new()),
            PatKind::Binding(mode, id, _, inner) => {
                let mut kids = vec![self.bind(id, pat.span)];
                kids.extend(inner.map(|inner| self.pat(inner)));
                (mode.prefix_str().trim_end().to_owned(), kids)
            }
            PatKind::Struct(ref qpath, fields, rest) => {
                let kids: Vec<Tree> = fields
                    .iter()
                    .map(|field| {
                        let inner = self.pat(field.pat);
                        let text = format!("{}:", field.ident);
                        let label = self.labels.id(CodeKind::Pattern, &text);
                        Tree::new(label, NO_TYPE, field.span, vec![inner])
                    })
                    .collect();
                let rest = if rest.is_some() { ".." } else { "" };
                (format!("{}{{{rest}", self.pat_path(qpath, pat)), kids)
            }
            PatKind::TupleStruct(ref qpath, parts, rest) => {
                let kids = parts.iter().map(|part| self.pat(part)).collect();
                let rest = rest.as_opt_usize();
                (format!("{}({rest:?}", self.pat_path(qpath, pat)), kids)
            }
            PatKind::Tuple(parts, rest) => {
                let kids = parts.iter().map(|part| self.pat(part)).collect();
                (format!("({:?}", rest.as_opt_usize()), kids)
            }
            PatKind::Or(parts) => (
                "|".to_owned(),
                parts.iter().map(|part| self.pat(part)).collect(),
            ),
            PatKind::Ref(inner, _, mutability) => (
                format!("&{}", mutability.prefix_str()),
                vec![self.pat(inner)],
            ),
            PatKind::Expr(value) => self.pat_value(value),
            PatKind::Range(from, to, end) => {
                let mut edge = |edge: Option<&'tcx hir::PatExpr<'tcx>>| {
                    edge.map_or_else(Default::default, |edge| self.pat_value(edge))
                };
                let ((from, mut kids), (to, more)) = (edge(from), edge(to));
                kids.extend(more);
                (format!("{from}{end:?}{to}"), kids)
            }
            PatKind::Slice(before, middle, after) => {
                let text = format!("[{}{}{}", before.len(), middle.is_some(), after.len());
                let kids = before
                    .iter()
                    .chain(middle)
                    .chain(after)
                    .map(|part| self.pat(part))
                    .collect();
                (text, kids)
            }
            _ => {
                let mut inside = Inside::new(self);
                intravisit::walk_pat(&mut inside, pat);
                let (hash, kids) = inside.finish();
                (format!("{:?}#{hash:x}", discriminant(&pat.kind)), kids)
            }
        };
        let label = self.labels.id(CodeKind::Pattern, &text);
        let ty = self.ty_label(self.typeck.node_type_opt(pat.hir_id));
        Tree::new(label, ty, pat.span, kids)
    }

    fn bind(&mut self, id: HirId, span: Span) -> Tree {
        let local = self.count;
        self.count += 1;
        let ty = self.typeck.node_type_opt(id);
        self.locals.insert(id, local);
        let name = self.tcx.hir_opt_name(id);
        let label = self.labels.id(
            CodeKind::Binding,
            name.as_ref().map_or("", |name| name.as_str()),
        );
        let ty = self.ty_label(ty);
        let mut tree = Tree::new(label, ty, span, Vec::new());
        tree.local = Some(local);
        tree
    }

    fn pat_path(&mut self, qpath: &'tcx QPath<'tcx>, pat: &'tcx hir::Pat<'tcx>) -> String {
        match self.typeck.qpath_res(qpath, pat.hir_id) {
            Res::Def(DefKind::Ctor(..), did) => self.token(self.tcx.parent(did)),
            Res::Def(DefKind::Variant, did) => self.token(did),
            _ => match self.typeck.pat_ty(pat).kind() {
                ty::Adt(adt, _) => self.token(adt.did()),
                _ => String::new(),
            },
        }
    }

    /// The text of a value in a pattern, and the types that its path fixes.
    fn pat_value(&mut self, value: &'tcx hir::PatExpr<'tcx>) -> (String, Vec<Tree>) {
        match value.kind {
            PatExprKind::Lit { lit, negated } => {
                let sign = if negated { "-" } else { "" };
                (format!("={sign}{}", literal_text(&lit.node)), Vec::new())
            }
            PatExprKind::Path(ref qpath) => match self.typeck.qpath_res(qpath, value.hir_id) {
                Res::Def(DefKind::Ctor(_, CtorKind::Const), did) => {
                    (self.token(self.tcx.parent(did)), Vec::new())
                }
                res => res.opt_def_id().map_or_else(Default::default, |did| {
                    let kids = self.path_types(qpath, did, value.hir_id);
                    (self.token(did), kids)
                }),
            },
        }
    }

    fn macro_call(
        &mut self,
        span: Span,
        ty: LabelId,
        visit: impl FnOnce(&mut Inside<'_, 'a, 'tcx>),
    ) -> Tree {
        let name = hir_util::expn_chain(span, 16)
            .last()
            .and_then(|expn| expn.macro_def_id)
            .map_or_else(String::new, |did| self.token(did));
        let mut inside = Inside::new(self);
        visit(&mut inside);
        let (hash, kids) = inside.finish();
        let label = self.labels.id(CodeKind::Macro, &format!("{name}#{hash:x}"));
        Tree::new(label, ty, span, kids)
    }
}

/// The index of the generic parameter that `arg` is.
fn param_index(arg: ty::GenericArg<'_>) -> Option<u32> {
    if let Some(ty::Param(param)) = arg.as_type().map(Ty::kind) {
        return Some(param.index);
    }
    match arg.as_const()?.kind() {
        ty::ConstKind::Param(param) => Some(param.index),
        _ => None,
    }
}

/// The pattern and the body of a desugared `for`, from the block of its loop.
fn for_parts<'tcx>(block: &'tcx hir::Block<'tcx>) -> Option<(&'tcx hir::Pat<'tcx>, Hir<'tcx>)> {
    let next = match (block.stmts, block.expr) {
        ([stmt], _) => match stmt.kind {
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => expr,
            _ => return None,
        },
        ([], Some(expr)) => expr,
        _ => return None,
    };
    let ExprKind::Match(_, [_, some], _) = next.kind else {
        return None;
    };
    let pat = match some.pat.kind {
        PatKind::Struct(_, [field], _) => field.pat,
        PatKind::TupleStruct(_, [pat], _) => pat,
        _ => return None,
    };
    Some((pat, some.body))
}

fn literal_text(lit: &LitKind) -> String {
    let long = |bytes: &[u8]| match std::str::from_utf8(bytes) {
        Ok(text) if text.len() <= LITERAL_TEXT => text.to_owned(),
        _ => format!("#{:x}", StableHash::new().field(bytes).finish()),
    };
    match lit {
        LitKind::Str(symbol, _) => format!("\"{}", long(symbol.as_str().as_bytes())),
        LitKind::ByteStr(symbol, _) => format!("b\"{}", long(symbol.as_byte_str())),
        LitKind::CStr(symbol, _) => format!("c\"{}", long(symbol.as_byte_str())),
        LitKind::Byte(byte) => format!("b'{byte}"),
        LitKind::Char(char) => format!("'{char}"),
        LitKind::Int(value, _) => value.get().to_string(),
        // `1.` and `1.0` are one number.
        LitKind::Float(symbol, _) => {
            let text = symbol.as_str().replace('_', "");
            text.parse::<f64>()
                .map_or(text, |value| format!("{value:?}"))
        }
        LitKind::Bool(value) => value.to_string(),
        LitKind::Err(_) => String::new(),
    }
}

/// The format string behind the bytes that `format_args!` compiles to, and what is between its
/// braces: runs of text with their length before them, and a byte with the two high bits set for
/// each `{}`, whose low bits say which options follow. None when the bytes are something else, such
/// as two runs in a row.
fn template_text(bytes: &[u8]) -> Option<(String, Vec<String>)> {
    let mut text = String::from("\"");
    let mut options = Vec::new();
    let mut rest = bytes;
    let mut is_after_text = false;
    loop {
        let (&head, after) = rest.split_first()?;
        rest = after;
        match head {
            0 if rest.is_empty() => return Some((text, options)),
            1..=0x80 if !is_after_text => {
                is_after_text = true;
                let len = if head == 0x80 {
                    let (len, after) = rest.split_first_chunk::<2>()?;
                    rest = after;
                    usize::from(u16::from_le_bytes(*len))
                } else {
                    usize::from(head)
                };
                let (piece, after) = rest.split_at_checked(len)?;
                rest = after;
                text.push_str(std::str::from_utf8(piece).ok()?);
            }
            0xc0..=0xff => {
                is_after_text = false;
                let option = format_options(head, &mut rest)?;
                text.extend(["{", &option, "}"]);
                // Not all that the byte says shows in the text.
                options.push(format!("{head:x}{option}"));
            }
            _ => return None,
        }
    }
}

/// The options of one `{}` as they are written, such as `:>8.3`, from the numbers after `head`.
/// The bits are those of `rustc_ast_lowering::format`. The trait, such as `?`, is not in them.
fn format_options(head: u8, rest: &mut &[u8]) -> Option<String> {
    const DEFAULT: u32 = 0x6000_0020;
    let mut number = |bit: u8, len: usize| -> Option<Option<u32>> {
        if head & (1 << bit) == 0 {
            return Some(None);
        }
        let (bytes, after) = rest.split_at_checked(len)?;
        *rest = after;
        let number = bytes
            .iter()
            .rfold(0, |sum, &byte| sum << 8 | u32::from(byte));
        Some(Some(number))
    };
    let flags = number(0, 4)?.unwrap_or(DEFAULT);
    let (width, precision, argument) = (number(1, 2)?, number(2, 2)?, number(3, 2)?);
    let has = |bit: u32| flags & (1 << bit) != 0;
    let count = |number: Option<u32>, from_argument: u8| {
        let mark = if head & from_argument == 0 { "" } else { "$" };
        format!("{}{mark}", number.unwrap_or(0))
    };
    let mut text = String::new();
    if let Some(align) = ["<", ">", "^"].get((flags >> 29 & 3) as usize) {
        let fill = char::from_u32(flags & 0x1f_ffff)?;
        text.extend((fill != ' ').then_some(fill));
        text.push_str(align);
    }
    for (bit, mark) in [(21, "+"), (22, "-"), (23, "#"), (24, "0")] {
        text.push_str(if has(bit) { mark } else { "" });
    }
    if has(27) {
        text.push_str(&count(width, 1 << 4));
    }
    if has(28) {
        text.push('.');
        text.push_str(&count(precision, 1 << 5));
    }
    for (bit, mark) in [(25, "x?"), (26, "X?")] {
        text.push_str(if has(bit) { mark } else { "" });
    }
    if !text.is_empty() {
        text.insert(0, ':');
    }
    Some(argument.map_or_else(String::new, |argument| argument.to_string()) + &text)
}

/// Walks code that a macro wrote: hashes its shape and hands the code that the macro's caller
/// wrote in it to the builder.
struct Inside<'b, 'a, 'tcx> {
    builder: &'b mut Builder<'a, 'tcx>,
    hash: StableHash,
    kids: Vec<Tree>,
}

impl<'b, 'a, 'tcx> Inside<'b, 'a, 'tcx> {
    fn new(builder: &'b mut Builder<'a, 'tcx>) -> Self {
        Self {
            builder,
            hash: StableHash::new(),
            kids: Vec::new(),
        }
    }

    fn finish(self) -> (u64, Vec<Tree>) {
        (self.hash.finish(), self.kids)
    }

    fn feed(&mut self, value: impl std::hash::Hash) {
        self.hash = feed(self.hash, &value);
    }
}

/// The code as written.
fn source(tcx: TyCtxt<'_>, span: Span) -> String {
    let text = tcx.sess.source_map().span_to_snippet(span);
    text.unwrap_or_else(|error| format!("{span:?}: {error:?}"))
}

/// A call of a built-in macro whose value is not all that it says.
enum BuiltIn {
    /// The value is a place in the code. Empty for a call that another macro makes.
    Place(String),
    /// The value comes from the build, where it can be the same for another call.
    Build(String),
}

/// The built-in macro that wrote the code at `span`.
fn built_in(tcx: TyCtxt<'_>, span: Span) -> Option<BuiltIn> {
    let expn = hir_util::expn_chain(span, 16).next()?;
    let ExpnKind::Macro(_, name) = expn.kind else {
        return None;
    };
    let places = ["line", "column", "file", "module_path"];
    match name.as_str() {
        "cfg" | "env" | "option_env" | "include_str" | "include_bytes" => {
            let call = source(tcx, expn.call_site);
            // The caller of the macro around it says what `$name` is.
            Some(BuiltIn::Build(if call.contains('$') {
                source(tcx, span.source_callsite())
            } else {
                call
            }))
        }
        name if places.contains(&name) || name == "concat" => {
            let call = source(tcx, expn.call_site);
            let has_place = |place: &&str| call.contains(&format!("{place}!"));
            if name == "concat" && !places.iter().any(has_place) {
                return None;
            }
            Some(BuiltIn::Place(if expn.call_site.from_expansion() {
                String::new()
            } else {
                call
            }))
        }
        _ => None,
    }
}

impl<'tcx> Visitor<'tcx> for Inside<'_, '_, 'tcx> {
    type NestedFilter = rustc_middle::hir::nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.builder.tcx
    }

    fn visit_nested_body(&mut self, id: hir::BodyId) {
        hir_util::visit_nested_body(self, self.builder.tcx, id, |v| &mut v.builder.typeck);
    }

    fn visit_expr(&mut self, expr: Hir<'tcx>) {
        if !from_macro(expr.span) {
            self.feed("written");
            let tree = self.builder.expr(expr);
            self.kids.push(tree);
            return;
        }
        self.feed(discriminant(&expr.kind));
        let built_in = built_in(self.builder.tcx, expr.span);
        if let Some(BuiltIn::Build(call)) = &built_in {
            self.feed(call);
        }
        match expr.kind {
            ExprKind::Lit(lit) => {
                let value = literal_text(&lit.node);
                let text = match (built_in, lit.node) {
                    (Some(BuiltIn::Place(call)), _) if call.is_empty() => return,
                    (Some(BuiltIn::Place(call)), _) => call,
                    (Some(BuiltIn::Build(call)), _) => {
                        self.feed(value);
                        call
                    }
                    (None, LitKind::ByteStr(symbol, _)) => {
                        match template_text(symbol.as_byte_str()) {
                            Some((text, options)) => {
                                // Nobody can pass these as a value.
                                self.feed(options);
                                text
                            }
                            None => value,
                        }
                    }
                    _ => value,
                };
                if matches!(lit.node, LitKind::Str(..) | LitKind::ByteStr(..)) {
                    // The text of a format string or a message.
                    let label = self.builder.labels.id(CodeKind::Literal, &text);
                    let kid = Tree::new(label, NO_TYPE, expr.span, Vec::new());
                    self.kids.push(kid);
                } else {
                    self.feed(text);
                }
            }
            ExprKind::MethodCall(segment, ..) => {
                let did = self.builder.typeck.type_dependent_def_id(expr.hir_id);
                let text = did.map_or_else(
                    || segment.ident.as_str().to_owned(),
                    |did| self.builder.token(did),
                );
                self.feed(text);
            }
            ExprKind::Field(_, name) => self.feed(name.as_str()),
            ExprKind::Binary(op, ..) => self.feed(discriminant(&op.node)),
            ExprKind::AssignOp(op, ..) => self.feed(discriminant(&op.node)),
            ExprKind::Unary(op, _) => self.feed(discriminant(&op)),
            ExprKind::AddrOf(_, mutability, _) => self.feed(mutability.prefix_str()),
            ExprKind::Break(to, _) | ExprKind::Continue(to) => {
                let depth = self.builder.loop_depth(to);
                self.feed(depth);
            }
            ExprKind::Struct(_, fields, _) => {
                for field in fields {
                    self.feed(field.ident.as_str());
                }
            }
            ExprKind::OffsetOf(_, fields) => {
                for field in fields {
                    self.feed(field.as_str());
                }
            }
            ExprKind::InlineAsm(asm) => {
                self.feed(InlineAsmTemplatePiece::to_string(asm.template));
                self.feed(asm.options.human_readable_names());
                for (operand, _) in asm.operands {
                    self.feed(discriminant(operand));
                    self.feed(operand.reg().map(|reg| reg.to_string()));
                }
            }
            _ => {}
        }
        // What a `break` inside can leave.
        let is_target = matches!(expr.kind, ExprKind::Loop(..) | ExprKind::Block(_, Some(_)));
        if is_target {
            self.builder.loops.push(expr.hir_id);
        }
        intravisit::walk_expr(self, expr);
        if is_target {
            self.builder.loops.pop();
        }
    }

    fn visit_stmt(&mut self, stmt: &'tcx hir::Stmt<'tcx>) {
        if let StmtKind::Item(id) = stmt.kind {
            let item = self.builder.tcx.hir_item(id);
            let hash = self.builder.item_hash(item, item.span.source_callsite());
            self.feed(hash);
            if items::is_state(self.builder.tcx, item) {
                let label = self.builder.labels.id(CodeKind::Item, "state ");
                let kid = Tree::new(label, NO_TYPE, item.span, Vec::new());
                self.kids.push(kid);
            }
        }
        intravisit::walk_stmt(self, stmt);
    }

    fn visit_pat(&mut self, pat: &'tcx hir::Pat<'tcx>) {
        if !from_macro(pat.span) {
            self.feed("written pattern");
            let tree = self.builder.pat(pat);
            self.kids.push(tree);
            return;
        }
        self.feed(discriminant(&pat.kind));
        if let PatKind::Binding(mode, id, ..) = pat.kind {
            self.feed(mode.prefix_str());
            self.builder.bind(id, pat.span);
        }
        if let PatKind::Struct(_, fields, _) = pat.kind {
            for field in fields {
                self.feed(field.ident.as_str());
            }
        }
        intravisit::walk_pat(self, pat);
    }

    fn visit_pat_expr(&mut self, value: &'tcx hir::PatExpr<'tcx>) {
        let (text, kids) = self.builder.pat_value(value);
        self.feed(text);
        self.kids.extend(kids);
    }

    fn visit_ty(&mut self, ty: &'tcx hir::Ty<'tcx, hir::AmbigArg>) {
        let typeck = self.builder.typeck;
        let resolved = (ty.hir_id.owner == typeck.hir_owner)
            .then(|| typeck.node_type_opt(ty.hir_id))
            .flatten();
        if let Some(ty) = resolved {
            let text = self.builder.labels.ty_text(ty);
            self.feed(text);
        } else {
            intravisit::walk_ty(self, ty);
        }
    }

    fn visit_qpath(&mut self, qpath: &'tcx QPath<'tcx>, id: HirId, _span: Span) {
        match self.builder.typeck.qpath_res(qpath, id) {
            Res::Local(local) => match self.builder.locals.get(&local).copied() {
                Some(local) if !from_macro(self.builder.tcx.hir_span(id)) => self.feed(local),
                _ => self.feed("local"),
            },
            res => {
                if let Some(did) = res.opt_def_id() {
                    let token = self.builder.token(did);
                    self.feed(token);
                }
            }
        }
        intravisit::walk_qpath(self, qpath, id);
    }
}
