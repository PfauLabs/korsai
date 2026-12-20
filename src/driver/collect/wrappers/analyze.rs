use std::collections::{BTreeMap, BTreeSet};

use rustc_ast::LitKind;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    self as hir, BinOpKind, Block, Body, Expr, ExprKind, FnDecl, ImplicitSelfKind, QPath, StmtKind,
    UnOp,
};
use rustc_middle::ty::print::with_no_trimmed_paths;
use rustc_middle::ty::{self, TyCtxt, TypeckResults};

use korsai::wire::{
    CanonicalKey, ForwardTarget, RawAccessor, RawForwarder, StableHash, WireAccess, WireItemKind,
    WireShape,
};

use crate::access::{self, Assignment};
use crate::keys::{KeyBuilder, def_token, hash_arg};
use crate::types;

const PASSES: [&str; 32] = [
    "Ok",
    "Some",
    "as_deref",
    "as_deref_mut",
    "as_mut",
    "as_mut_slice",
    "as_path",
    "as_ref",
    "as_slice",
    "as_str",
    "borrow",
    "borrow_mut",
    "clone",
    "cloned",
    "copied",
    "deref",
    "deref_mut",
    "expect",
    "get",
    "get_mut",
    "into_inner",
    "load",
    "lock",
    "read",
    "replace",
    "set",
    "store",
    "swap",
    "take",
    "to_owned",
    "unwrap",
    "write",
];

const OVERWRITES: [&str; 5] = ["replace", "set", "store", "swap", "take"];

pub struct Wrappers {
    pub forwarder: Option<RawForwarder>,
    pub accessor: Option<RawAccessor>,
}

#[derive(Default)]
struct Op {
    field: Option<CanonicalKey>,
    def_id: Option<DefId>,
    lent: bool,
    shared_borrow: bool,
    write: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Lending {
    #[default]
    No,
    Overwrite,
    Parameter,
}

#[derive(Default)]
struct Effects {
    ops: BTreeMap<String, Op>,
    lending: Lending,
    computes: bool,
    disqualified: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Passing {
    Owned,
    Shared,
    Exclusive,
}

struct Function<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    def_id: LocalDefId,
    item_key: &'a CanonicalKey,
    parent_key: Option<&'a CanonicalKey>,
    inputs: &'tcx [hir::Param<'tcx>],
    receiver: bool,
    passing: Option<Passing>,
}

/// The call a forwarder's body makes, after `.clone()`, identity casts and `+ 0` are dropped.
struct Forwarding<'tcx> {
    call: &'tcx Expr<'tcx>,
    fields: Vec<&'tcx Expr<'tcx>>,
    arg_map: Vec<u32>,
    stripped: bool,
}

pub fn wrappers<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    def_id: LocalDefId,
    fn_decl: &FnDecl<'tcx>,
    body: &'tcx Body<'tcx>,
    item_key: &CanonicalKey,
    parent_key: Option<&CanonicalKey>,
) -> Wrappers {
    let typeck = tcx.typeck(def_id);
    let receiver = fn_decl.implicit_self().has_implicit_self();
    let passing = passing_of(tcx, def_id, fn_decl);

    let reader = Function {
        tcx,
        typeck,
        keys,
        def_id,
        item_key,
        parent_key,
        inputs: body.params,
        receiver,
        passing,
    };

    let forwarder = reader
        .forwarding(body.value)
        .and_then(|forwarding| reader.forwarder(forwarding));
    // A body with code for other configurations (`#[cfg(..)]` statements) does more than hand out
    // a field there, as when the field exists on one platform only.
    let accessor = if reader.receiver
        && reader.passing.is_some()
        && !tcx
            .sess
            .source_map()
            .span_to_snippet(body.value.span)
            .is_ok_and(|text| text.contains("#[cfg"))
        && reader
            .parent_key
            .is_some_and(|parent| parent.kind == WireItemKind::Type)
    {
        let mut effects = Effects::default();
        let mut visitor = EffectsVisitor {
            func: &reader,
            effects: &mut effects,
        };
        visitor.visit_expr(body.value);
        (!effects.computes && !effects.disqualified && !effects.ops.is_empty())
            .then(|| reader.accessor(&effects))
            .flatten()
    } else {
        None
    };

    Wrappers {
        forwarder,
        accessor,
    }
}

fn passing_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    def_id: LocalDefId,
    fn_decl: &FnDecl<'tcx>,
) -> Option<Passing> {
    match fn_decl.implicit_self() {
        ImplicitSelfKind::None => None,
        ImplicitSelfKind::RefImm => Some(Passing::Shared),
        ImplicitSelfKind::RefMut => Some(Passing::Exclusive),
        ImplicitSelfKind::Imm | ImplicitSelfKind::Mut => {
            let sig = tcx
                .fn_sig(def_id)
                .instantiate_identity()
                .skip_normalization()
                .skip_binder();
            let first = sig.inputs().first().copied()?;
            match first.kind() {
                ty::Ref(_, _, mutbl) if mutbl.is_mut() => Some(Passing::Exclusive),
                ty::Ref(..) => Some(Passing::Shared),
                _ => Some(Passing::Owned),
            }
        }
    }
}

fn unwrapped<'tcx>(mut expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
    loop {
        if let Some(inner) = access::peel_try_or_await(expr) {
            expr = inner;
            continue;
        }
        match expr.kind {
            ExprKind::AddrOf(_, _, inner)
            | ExprKind::Unary(UnOp::Deref, inner)
            | ExprKind::DropTemps(inner) => expr = inner,
            _ => return expr,
        }
    }
}

fn last_name<'a>(expr: &'a Expr<'a>) -> &'a str {
    match expr.kind {
        ExprKind::Path(QPath::Resolved(_, path)) => {
            path.segments.last().map_or("", |s| s.ident.as_str())
        }
        ExprKind::Path(QPath::TypeRelative(_, seg)) => seg.ident.as_str(),
        _ => "",
    }
}

struct EffectsVisitor<'a, 'tcx> {
    func: &'a Function<'a, 'tcx>,
    effects: &'a mut Effects,
}

impl<'tcx> Visitor<'tcx> for EffectsVisitor<'_, 'tcx> {
    fn visit_item(&mut self, _item: &'tcx hir::Item<'tcx>) {
        // Do not walk nested items inside function bodies.
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.effects.computes || self.effects.disqualified {
            return;
        }
        // Unwrap `?` and `.await` desugarings without walking synthetic Match/Branch calls.
        if let Some(inner) = access::peel_try_or_await(expr) {
            self.visit_expr(inner);
            return;
        }

        // Check non-vec macro expansions (excluding compiler desugarings).
        let mut from_vec = false;
        if expr.span.from_expansion()
            && let Some(macro_did) = expr.span.ctxt().outer_expn_data().macro_def_id
        {
            if self.func.tcx.item_name(macro_did).as_str() == "vec" {
                from_vec = true;
            } else {
                self.effects.computes = true;
                return;
            }
        }

        match expr.kind {
            // A struct literal builds a new value (`Config { tests: None, ..config }`) rather
            // than handing out a field.
            ExprKind::Binary(..)
            | ExprKind::AssignOp(..)
            | ExprKind::If(..)
            | ExprKind::Loop(..)
            | ExprKind::Match(..)
            | ExprKind::Struct(..) => {
                self.effects.computes = true;
            }
            ExprKind::Unary(op, _) if op != UnOp::Deref => {
                self.effects.computes = true;
            }
            ExprKind::Call(callee, _) if !from_vec => {
                let parameter = self.func.is_param(callee);
                let name = last_name(callee);
                self.effects.computes |= !parameter && !PASSES.contains(&name);
                if parameter {
                    self.effects.lending = Lending::Parameter;
                }
            }
            ExprKind::MethodCall(segment, receiver, args, _) if !from_vec => {
                self.func
                    .method(segment.ident.as_str(), receiver, args, self.effects);
            }
            ExprKind::Field(..) => {
                self.func.field(expr, self.effects);
            }
            _ => {}
        }

        if !self.effects.computes && !self.effects.disqualified {
            intravisit::walk_expr(self, expr);
        }
    }
}

impl<'tcx> Function<'_, 'tcx> {
    fn is_param(&self, expr: &Expr<'_>) -> bool {
        self.position(expr)
            .is_some_and(|pos| !self.receiver || pos > 0)
    }

    fn is_self(&self, expr: &Expr<'_>) -> bool {
        self.receiver && self.position(expr) == Some(0)
    }

    fn self_field<'e>(&self, expr: &'e Expr<'e>) -> Option<&'e Expr<'e>> {
        let ExprKind::Field(base, _) = expr.kind else {
            return None;
        };
        let base = unwrapped(base);
        self.is_self(base).then_some(expr)
    }

    fn method(
        &self,
        name: &str,
        receiver: &'tcx Expr<'tcx>,
        args: &'tcx [Expr<'tcx>],
        effects: &mut Effects,
    ) {
        effects.computes |= !PASSES.contains(&name);
        if !OVERWRITES.contains(&name) {
            return;
        }
        let receiver = unwrapped(receiver);
        let Some(field_expr) = self.self_field(receiver) else {
            return;
        };
        if args.is_empty() || args.iter().any(|arg| self.stores_param(arg)) {
            effects.lending = effects.lending.max(Lending::Overwrite);
            let op = self.op(effects, field_expr);
            op.write = true;
        } else {
            effects.disqualified = true;
        }
    }

    fn field(&self, expr: &'tcx Expr<'tcx>, effects: &mut Effects) {
        if self.self_field(expr).is_none() || access::is_called(self.tcx, expr.hir_id) {
            return;
        }
        if access::reaches_inside(self.tcx, expr.hir_id) {
            effects.disqualified = true;
        } else if let Some(assignment) = access::assignment(self.tcx, expr.hir_id) {
            match assignment {
                Assignment::Plain(rhs) if self.stores_param(rhs) => {
                    let op = self.op(effects, expr);
                    op.write = true;
                }
                Assignment::Plain(_) | Assignment::Compound => {
                    effects.disqualified = true;
                }
            }
        } else {
            let mode = access::place(self.tcx, Some(self.typeck), expr.hir_id)
                .unwrap_or(WireAccess::CopyOrRead);
            let op = self.op(effects, expr);
            op.shared_borrow |= mode == WireAccess::SharedBorrow;
            op.lent |= matches!(mode, WireAccess::MethodCall | WireAccess::Work);
        }
    }

    fn op<'e>(&self, effects: &'e mut Effects, field_expr: &'tcx Expr<'tcx>) -> &'e mut Op {
        let field_name = match field_expr.kind {
            ExprKind::Field(_, ident) => ident.as_str().to_owned(),
            _ => String::new(),
        };
        let op = effects.ops.entry(field_name).or_default();
        if op.field.is_none() {
            let resolved_def = self.resolve_field_def(field_expr);
            op.field = resolved_def.and_then(|did| self.keys.key_for_def(did));
            op.def_id = resolved_def;
        }
        op
    }

    fn resolve_field_def(&self, field_expr: &'tcx Expr<'tcx>) -> Option<DefId> {
        let ExprKind::Field(base, _) = field_expr.kind else {
            return None;
        };
        let base_ty = self.typeck.expr_ty_adjusted(base).peel_refs();
        let ty::Adt(adt_def, _) = base_ty.kind() else {
            return None;
        };
        if adt_def.is_enum() {
            return None;
        }
        let field_idx = self.typeck.field_index(field_expr.hir_id);
        adt_def
            .non_enum_variant()
            .fields
            .get(field_idx)
            .map(|f| f.did)
    }

    fn stores_param(&self, expr: &'tcx Expr<'tcx>) -> bool {
        let expr = unwrapped(expr);
        match expr.kind {
            ExprKind::Call(callee, args) => {
                PASSES.contains(&last_name(callee))
                    && matches!(args, [arg] if self.stores_param(arg))
            }
            ExprKind::MethodCall(segment, receiver, _, _) => {
                PASSES.contains(&segment.ident.as_str()) && self.stores_param(receiver)
            }
            _ => self.is_param(expr),
        }
    }

    fn forwarding(&self, body_expr: &'tcx Expr<'tcx>) -> Option<Forwarding<'tcx>> {
        let ExprKind::Block(block, _) = body_expr.kind else {
            return None;
        };
        let single = single_statement_expr(block)?;
        let mut stripped = false;
        let mut call = match single.kind {
            ExprKind::Ret(Some(inner)) => inner,
            _ => single,
        };
        while let Some(inner) = self.identity_operand(call) {
            call = inner;
            stripped = true;
        }
        let args: &[Expr<'tcx>] = match call.kind {
            ExprKind::Call(_, args) | ExprKind::MethodCall(_, _, args, _) => args,
            _ => return None,
        };
        let mut arg_map = Vec::new();
        let mut fields = Vec::new();
        if let ExprKind::MethodCall(_, receiver, _, _) = call.kind {
            let mut base = self.peeled(receiver, &mut stripped);
            while let ExprKind::Field(inner, _) = base.kind {
                fields.push(base);
                base = self.peeled(inner, &mut stripped);
            }
            let pos = self.position(base)?;
            if !((self.receiver && pos == 0) || (fields.is_empty() && (!self.receiver || pos > 0)))
            {
                return None;
            }
            fields.reverse();
            arg_map.push(pos);
        }
        for arg in args {
            let value = self.peeled(arg, &mut stripped);
            arg_map.push(self.position(value)?);
        }
        Some(Forwarding {
            call,
            fields,
            arg_map,
            stripped,
        })
    }

    /// `expr` without references, derefs, `?`, `.await` and the operations `identity_operand`
    /// drops; `stripped` is set when one of the last is dropped.
    fn peeled(&self, mut expr: &'tcx Expr<'tcx>, stripped: &mut bool) -> &'tcx Expr<'tcx> {
        loop {
            expr = unwrapped(expr);
            match self.identity_operand(expr) {
                Some(inner) => {
                    expr = inner;
                    *stripped = true;
                }
                None => return expr,
            }
        }
    }

    /// The operand of `.clone()`, of an `as` cast to its own type, or of `+ 0` on a number.
    fn identity_operand(&self, expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
        match expr.kind {
            ExprKind::MethodCall(_, receiver, [], _) => {
                let did = self.typeck.type_dependent_def_id(expr.hir_id)?;
                let clone = self.tcx.lang_items().clone_trait();
                (clone.is_some() && self.tcx.trait_of_assoc(did) == clone).then_some(receiver)
            }
            ExprKind::Cast(inner, _) => {
                (self.typeck.expr_ty_opt(inner) == self.typeck.expr_ty_opt(expr)).then_some(inner)
            }
            ExprKind::Binary(op, lhs, rhs)
                if op.node == BinOpKind::Add
                    && self
                        .typeck
                        .expr_ty_opt(expr)
                        .is_some_and(ty::Ty::is_integral) =>
            {
                if is_zero(rhs) {
                    Some(lhs)
                } else if is_zero(lhs) {
                    Some(rhs)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// The position of the parameter `expr` names, `self` first.
    fn position(&self, expr: &Expr<'_>) -> Option<u32> {
        let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind else {
            return None;
        };
        let Res::Local(id) = path.res else {
            return None;
        };
        let index = self
            .inputs
            .iter()
            .position(|param| param.pat.hir_id == id)?;
        u32::try_from(index).ok()
    }

    fn forwarder(&self, forwarding: Forwarding<'tcx>) -> Option<RawForwarder> {
        let Forwarding {
            call,
            fields,
            arg_map,
            stripped,
        } = forwarding;
        let (target_did, args_of, is_method) = match call.kind {
            ExprKind::Call(callee, _) => {
                let ExprKind::Path(ref qpath) = callee.kind else {
                    return None;
                };
                match self.typeck.qpath_res(qpath, callee.hir_id) {
                    Res::Def(DefKind::Fn | DefKind::AssocFn, did) => (did, callee.hir_id, false),
                    _ => return None,
                }
            }
            ExprKind::MethodCall(..) => {
                let did = self.typeck.type_dependent_def_id(call.hir_id)?;
                (did, call.hir_id, true)
            }
            _ => return None,
        };

        let target = match self.keys.key_for_def(target_did) {
            Some(key) if &key == self.item_key || key.kind != WireItemKind::Function => {
                return None;
            }
            Some(key) => ForwardTarget::Workspace(key),
            None => ForwardTarget::External(callee_token(self.tcx, target_did)),
        };
        if is_method && !matches!(self.tcx.def_kind(target_did), DefKind::AssocFn) {
            return None;
        }

        let mut field_keys = Vec::new();
        if !fields.is_empty() {
            let parent = self.parent_key?;
            if parent.kind != WireItemKind::Type {
                return None;
            }
            for &field_expr in &fields {
                let field_did = self.resolve_field_def(field_expr)?;
                let field_key = self.keys.key_for_def(field_did)?;
                if field_key.kind != WireItemKind::Field {
                    return None;
                }
                field_keys.push((field_did, field_key));
            }
            if let Some(&(first_did, _)) = field_keys.first() {
                let first_parent = self.keys.parent_of_def(first_did);
                if first_parent.as_ref() != Some(parent) {
                    return None;
                }
            }
        }

        Some(RawForwarder {
            item: self.item_key.clone(),
            target,
            fields: field_keys.into_iter().map(|(_, key)| key).collect(),
            arg_map,
            instance: self.instance(args_of),
            stripped,
        })
    }

    /// Hashes the generic arguments of the call at `args_of` and this function's parameter
    /// types.
    fn instance(&self, args_of: hir::HirId) -> u64 {
        let sig = self
            .tcx
            .fn_sig(self.def_id)
            .instantiate_identity()
            .skip_normalization();
        let inputs = sig.skip_binder().inputs().iter().map(|&input| input.into());
        let args = self
            .typeck
            .node_args(args_of)
            .iter()
            .chain([self.tcx.types.unit.into()])
            .chain(inputs);
        args.fold(StableHash::new(), |hash, arg| hash_arg(self.tcx, hash, arg))
            .finish()
    }

    /// Adds the types mentioned in trait bounds and `impl Trait` parameter predicates
    /// (e.g., `each: impl FnOnce(&mut Vec<u32>) -> R`).
    fn bound_parts(&self, written: &mut Vec<ty::Ty<'tcx>>) {
        for &(clause, _) in self.tcx.clauses_of(self.def_id).clauses {
            match clause.kind().skip_binder() {
                ty::ClauseKind::Trait(pred) => {
                    for arg in pred.trait_ref.args {
                        if let ty::GenericArgKind::Type(ty) = arg.kind() {
                            written.extend(types::parts(ty));
                        }
                    }
                }
                ty::ClauseKind::Projection(pred) => {
                    for arg in pred.projection_term.args {
                        if let ty::GenericArgKind::Type(ty) = arg.kind() {
                            written.extend(types::parts(ty));
                        }
                    }
                    if let Some(ty) = pred.term.as_type() {
                        written.extend(types::parts(ty));
                    }
                }
                _ => {}
            }
        }
    }

    fn accessor(&self, effects: &Effects) -> Option<RawAccessor> {
        let parent = self.parent_key?;
        let passing = self.passing?;
        if !self.receiver || parent.kind != WireItemKind::Type {
            return None;
        }
        let sig = self
            .tcx
            .fn_sig(self.def_id)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder();
        let ret_ty = sig.output();
        let self_base = sig.inputs().first().map(|ty| ty.peel_refs());
        let chaining_builder = effects.lending != Lending::Parameter
            && self_base.is_some_and(|base| returns_self_or_mut_self(base, ret_ty));
        let ret = (!ret_ty.is_unit()).then_some(ret_ty);
        let held = ret.map_or_default(types::held_parts);
        let mut written = ret.map_or_default(types::parts);
        for &param_ty in sig.inputs().iter().skip(1) {
            written.extend(types::parts(param_ty));
        }
        self.bound_parts(&mut written);

        let lends_to_write = effects.lending != Lending::No
            || held.iter().any(|&part| {
                matches!(part.kind(), ty::Ref(_, _, m) if m.is_mut())
                    || matches!(part.kind(), ty::RawPtr(_, m) if m.is_mut())
                    || types::lends(self.tcx, part) == Some(hir::Mutability::Mut)
            });
        let writes = effects.ops.values().any(|op| op.write);
        let to_read = passing == Passing::Shared && !writes && !lends_to_write;
        let returns_owned = ret.is_some()
            && !held.iter().any(|&part| {
                part.is_ref() || part.is_raw_ptr() || types::lends(self.tcx, part).is_some()
            });
        let moves_out = passing == Passing::Exclusive && effects.lending != Lending::Parameter;
        let copies_out = (to_read || moves_out) && returns_owned;
        let whole = passing == Passing::Owned;

        let mut lent = BTreeSet::new();
        let mut copied = BTreeSet::new();
        let mut stored = BTreeSet::new();

        for op in effects.ops.values() {
            let field_key = op.field.as_ref()?;
            let field_did = op.def_id?;
            if field_key.kind != WireItemKind::Field {
                return None;
            }
            if self.keys.parent_of_def(field_did).as_ref() != Some(parent) {
                return None;
            }
            let field_ty = self
                .tcx
                .type_of(field_did)
                .instantiate_identity()
                .skip_normalization();
            if chaining_builder
                && self_base.is_some_and(|base| !types::mentioned(self.tcx, &[base], field_ty))
            {
                return None;
            }
            if !types::mentioned(self.tcx, &written, field_ty) {
                return None;
            }
            let field_shape = types::shape(self.tcx, field_ty);
            let field_plain = matches!(field_shape, WireShape::Scalar | WireShape::Plain);

            let stores_only = op.write && !op.lent && !op.shared_borrow;
            let lends = !whole
                && !copies_out
                && !stores_only
                && (op.lent || op.write || (op.shared_borrow && !field_plain));
            if lends {
                lent.insert(field_key.clone());
                copied.remove(field_key);
                stored.remove(field_key);
            } else if !lent.contains(field_key) {
                copied.insert(field_key.clone());
                if !whole && stores_only {
                    stored.insert(field_key.clone());
                }
            }
        }

        Some(RawAccessor {
            item: self.item_key.clone(),
            lent: lent.into_iter().collect(),
            copied: copied.into_iter().collect(),
            stored: stored.into_iter().collect(),
            to_read,
        })
    }
}

fn returns_self_or_mut_self<'tcx>(self_base: ty::Ty<'tcx>, ret_ty: ty::Ty<'tcx>) -> bool {
    let out_base = match ret_ty.kind() {
        ty::Ref(_, inner, hir::Mutability::Mut) => inner,
        ty::Ref(..) => return false,
        _ => ret_ty,
    };
    match (self_base.kind(), out_base.kind()) {
        (ty::Adt(a, _), ty::Adt(b, _)) => a.did() == b.did(),
        _ => false,
    }
}

fn single_statement_expr<'tcx>(block: &'tcx Block<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let mut found = None;
    for stmt in block.stmts {
        match stmt.kind {
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => {
                if !matches!(expr.kind, ExprKind::Lit(_)) && found.replace(expr).is_some() {
                    return None;
                }
            }
            StmtKind::Let(_) | StmtKind::Item(_) => return None,
        }
    }
    if let Some(tail) = block.expr
        && found.replace(tail).is_some()
    {
        return None;
    }
    found
}

fn is_zero(expr: &Expr<'_>) -> bool {
    matches!(expr.kind, ExprKind::Lit(lit) if matches!(lit.node, LitKind::Int(value, _) if value.get() == 0))
}

/// [`def_token`], with an inherent impl named by its self type, which does not change with the
/// order of impls in the crate: `alloc::vec::Vec::len`, `str::len`.
fn callee_token(tcx: TyCtxt<'_>, did: DefId) -> String {
    let Some(block) = tcx.inherent_impl_of_assoc(did) else {
        return def_token(tcx, did);
    };
    let self_ty = tcx
        .type_of(block)
        .instantiate_identity()
        .skip_normalization();
    let owner = if let ty::Adt(adt, _) = self_ty.kind() {
        def_token(tcx, adt.did())
    } else {
        with_no_trimmed_paths!(self_ty.to_string())
    };
    format!("{owner}::{}", tcx.item_name(did))
}
