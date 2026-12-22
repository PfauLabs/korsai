//! Facts for `pass-through-layer` and `forwarding-wrapper`: every production inherent method
//! and free function, its visibility, the workspace function its body only forwards to and
//! whether it checks its input; and the conversion impls that build workspace types.
//!
//! The forwarder facts of `body.rs` stop at `async fn`, `?` and `.await`; the service and
//! repository layers this rule looks for are mostly written that way, so this module reads
//! bodies itself.

use std::collections::{BTreeMap, HashSet};

use rustc_attr_ir::LangItem;
use rustc_hir::def::{CtorKind, CtorOf, DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    self as hir, Body, BodyId, ClosureKind, CoroutineDesugaring, CoroutineKind, Expr, ExprKind,
    ItemKind, MatchSource, PatKind, StmtKind, UnOp,
};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::adjustment::{Adjust, AutoBorrow, AutoBorrowMutability};
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};

use korsai::models::schema::ActiveModels;
use korsai::wire::{
    CanonicalKey, ConversionTrait, CrateFacts, LayerFnFlags, RawConversion, RawLayerFn,
    RawLayerType, WireLayer,
};

use crate::access::{peel_try_or_await, single_name};
use crate::attrs;
use crate::files::FilePathCache;
use crate::hir_util;
use crate::keys::KeyBuilder;
use crate::paths;

/// Standard library lock methods whose guard a forwarder may call through.
const STD_LOCKS: [&str; 3] = [
    "std::sync::Mutex::lock",
    "std::sync::RwLock::read",
    "std::sync::RwLock::write",
];

/// Standard library methods that give another value than they are called on, as a constructor
/// does to hold values of one form only.
const NORMALIZERS: [&str; 14] = [
    "abs",
    "clamp",
    "max",
    "min",
    "replace",
    "rem_euclid",
    "to_ascii_lowercase",
    "to_ascii_uppercase",
    "to_lowercase",
    "to_uppercase",
    "trim",
    "trim_end",
    "trim_matches",
    "trim_start",
];

/// Adds this unit's layer functions and their types to `facts` (production units only).
pub fn extract<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    models: &ActiveModels,
    paths: &FilePathCache,
    facts: &mut CrateFacts,
) {
    let derefs = deref_types(tcx);
    let mut types: BTreeMap<CanonicalKey, RawLayerType> = BTreeMap::new();
    for owner in tcx.hir_body_owners() {
        let Some((layer, adt)) = own_layer(tcx, keys, owner) else {
            continue;
        };
        let span = tcx
            .def_ident_span(owner)
            .unwrap_or_else(|| tcx.def_span(owner));
        if span.from_expansion() || tcx.def_span(owner).from_expansion() || is_ffi(tcx, owner, span)
        {
            continue;
        }
        let Some(item) = keys.key_for_def(owner.to_def_id()) else {
            continue;
        };
        if let (WireLayer::Type(key), Some(adt)) = (&layer, adt)
            && !types.contains_key(key)
        {
            types.insert(key.clone(), layer_type(tcx, paths, key, adt, &derefs));
        }
        let (file, line, column) = paths.span_location(tcx, span);
        let target = forwards_to(tcx, keys, models, owner)
            .filter(|&callee| callee != owner.to_def_id())
            .and_then(|callee| Some((keys.key_for_def(callee)?, target_layer(tcx, keys, callee)?)))
            .filter(|(_, target)| *target != layer);
        let constructor = adt.is_some_and(|adt| is_constructor(tcx, owner, adt));
        let mut flags = LayerFnFlags::EMPTY;
        flags.set(LayerFnFlags::VISIBLE, visible(tcx, owner));
        flags.set(
            LayerFnFlags::EXPORTED,
            tcx.effective_visibilities(()).is_reachable(owner),
        );
        flags.set(LayerFnFlags::CONSTRUCTOR, constructor);
        flags.set(
            LayerFnFlags::VALIDATES,
            checks_input(tcx, owner)
                || (constructor && (is_fallible(tcx, owner) || changes_input(tcx, owner))),
        );
        flags.set(LayerFnFlags::OWN_WORK, does_own_work(tcx, owner, adt));
        facts.layer_fns.push(RawLayerFn {
            item,
            layer,
            flags,
            target,
            file,
            line,
            column,
            sig_types: keys.fn_sig_types(owner),
        });
    }
    facts.layer_types = types.into_values().collect();
    facts.conversions = conversions(tcx, keys);
}

/// Impls of `From`, `TryFrom` and `FromStr` for workspace types.
fn conversions(tcx: TyCtxt<'_>, keys: &KeyBuilder<'_, '_>) -> Vec<RawConversion> {
    let mut found = Vec::new();
    for item_id in tcx.hir_crate_items(()).free_items() {
        let impl_did = item_id.owner_id.def_id;
        if !matches!(tcx.def_kind(impl_did), DefKind::Impl { of_trait: true }) {
            continue;
        }
        let Some(trait_ref) = tcx.impl_opt_trait_ref(impl_did.to_def_id()) else {
            continue;
        };
        let trait_did = trait_ref.instantiate_identity().skip_normalization().def_id;
        let via = if tcx.is_diagnostic_item(sym::From, trait_did) {
            ConversionTrait::From
        } else if tcx.is_diagnostic_item(sym::TryFrom, trait_did) {
            ConversionTrait::TryFrom
        } else if tcx.crate_name(trait_did.krate) == sym::core
            && tcx.item_name(trait_did).as_str() == "FromStr"
        {
            ConversionTrait::FromStr
        } else {
            continue;
        };
        let Some(adt) = impl_adt(tcx, impl_did.to_def_id()) else {
            continue;
        };
        let Some(target) = keys.key_for_def(adt) else {
            continue;
        };
        let validates = tcx
            .associated_item_def_ids(impl_did)
            .iter()
            .filter_map(|did| did.as_local())
            .filter(|&did| tcx.def_kind(did) == DefKind::AssocFn)
            .any(|did| checks_input(tcx, did) || changes_input(tcx, did));
        found.push(RawConversion {
            target,
            via,
            validates,
        });
    }
    found.sort();
    found.dedup();
    found
}

/// Whether the body branches or builds a `None` or an `Err`. `?`, `.await` and `for` loops
/// pass values on rather than check them.
fn checks_input(tcx: TyCtxt<'_>, owner: LocalDefId) -> bool {
    let mut finder = InputCheck {
        tcx,
        typeck: tcx.typeck(owner),
        found: false,
    };
    finder.visit_body(tcx.hir_body_owned_by(owner));
    finder.found
}

struct InputCheck<'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for InputCheck<'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_nested_body(&mut self, id: BodyId) {
        hir_util::visit_nested_body(self, self.tcx, id, |v| &mut v.typeck);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found {
            return;
        }
        self.found = match expr.kind {
            ExprKind::If(..)
            | ExprKind::Match(_, _, MatchSource::Normal | MatchSource::Postfix) => true,
            ExprKind::Path(ref qpath) => match self.typeck.qpath_res(qpath, expr.hir_id) {
                Res::Def(DefKind::Ctor(CtorOf::Variant, _), ctor) => {
                    let variant = self.tcx.parent(ctor);
                    self.tcx.is_lang_item(variant, LangItem::OptionNone)
                        || self.tcx.is_lang_item(variant, LangItem::ResultErr)
                }
                _ => false,
            },
            _ => false,
        };
        intravisit::walk_expr(self, expr);
    }
}

/// Whether the body changes a parameter before it uses it, so what it builds holds more than
/// what it was given: `ids.sort()`, `limit = limit.max(1)`, `Self(name.to_lowercase())`. A
/// changed copy does not count beside `Self(name)`, which stores the parameter as it came.
fn changes_input(tcx: TyCtxt<'_>, owner: LocalDefId) -> bool {
    let body = tcx.hir_body_owned_by(owner);
    let mut finder = InputChange {
        tcx,
        typeck: tcx.typeck(owner),
        params: body.params,
        in_place: false,
        copy: false,
        stored_as_is: false,
    };
    finder.visit_body(body);
    finder.in_place || finder.copy && !finder.stored_as_is
}

struct InputChange<'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    params: &'tcx [hir::Param<'tcx>],
    in_place: bool,
    copy: bool,
    stored_as_is: bool,
}

impl<'tcx> InputChange<'tcx> {
    /// A parameter passed by value, or a field of one.
    fn is_owned_param(&self, mut expr: &'tcx Expr<'tcx>) -> bool {
        while let ExprKind::Field(base, _) = expr.kind {
            expr = base;
        }
        self.is_param(expr) && !self.typeck.expr_ty(expr).is_ref()
    }

    fn is_param(&self, expr: &Expr<'_>) -> bool {
        let ExprKind::Path(hir::QPath::Resolved(None, path)) = expr.kind else {
            return false;
        };
        matches!(path.res, Res::Local(id) if self.params.iter().any(|param| param.pat.hir_id == id))
    }

    /// A chain of method calls and field reads that starts at a parameter.
    fn is_from_param(&self, mut expr: &'tcx Expr<'tcx>) -> bool {
        while let ExprKind::MethodCall(_, base, ..)
        | ExprKind::Field(base, _)
        | ExprKind::AddrOf(_, _, base)
        | ExprKind::Unary(UnOp::Deref, base) = expr.kind
        {
            expr = base;
        }
        self.is_param(expr)
    }

    fn builds_struct(&self, callee: &Expr<'_>) -> bool {
        let ExprKind::Path(ref qpath) = callee.kind else {
            return false;
        };
        matches!(
            self.typeck.qpath_res(qpath, callee.hir_id),
            Res::SelfCtor(_) | Res::Def(DefKind::Ctor(CtorOf::Struct, _), _)
        )
    }

    fn borrows_mutably(&self, expr: &Expr<'_>) -> bool {
        self.typeck.expr_adjustments(expr).iter().any(|adjustment| {
            matches!(
                adjustment.kind,
                Adjust::Borrow(AutoBorrow::Ref(AutoBorrowMutability::Mut { .. }))
            )
        })
    }
}

impl<'tcx> Visitor<'tcx> for InputChange<'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::Assign(place, ..)
            | ExprKind::AssignOp(_, place, _)
            | ExprKind::AddrOf(_, hir::Mutability::Mut, place) => {
                self.in_place |= self.is_owned_param(place);
            }
            ExprKind::MethodCall(_, receiver, ..) => {
                self.in_place |= self.is_owned_param(receiver) && self.borrows_mutably(receiver);
                self.copy |= is_std_method(self.tcx, self.typeck, expr, &NORMALIZERS)
                    && self.is_from_param(receiver);
            }
            ExprKind::Call(callee, [value]) if self.is_param(value) => {
                self.stored_as_is |= self.builds_struct(callee);
            }
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}

/// Whether the body is more than one expression over a field of `self`, as in
/// [`LayerFnFlags::OWN_WORK`]. `adt` is the type of the inherent impl.
fn does_own_work(tcx: TyCtxt<'_>, owner: LocalDefId, adt: Option<DefId>) -> bool {
    let body = tcx.hir_body_owned_by(owner);
    let ExprKind::Block(block, _) = body.value.kind else {
        return true;
    };
    let expr = match (block.stmts, block.expr) {
        ([], Some(tail)) => tail,
        ([statement], None) => match statement.kind {
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => expr,
            StmtKind::Let(_) | StmtKind::Item(_) => return true,
        },
        _ => return true,
    };
    let is_method = tcx.def_kind(owner) == DefKind::AssocFn
        && tcx.associated_item(owner.to_def_id()).is_method();
    let reader = FieldExpr {
        typeck: tcx.typeck(owner),
        receiver: is_method
            .then(|| body.params.first())
            .flatten()
            .map(|param| param.pat.hir_id),
        tcx,
        adt,
    };
    !reader.is_trivial(expr)
}

/// Reads one expression for [`does_own_work`].
struct FieldExpr<'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    /// The `self` parameter, for a method.
    receiver: Option<hir::HirId>,
    adt: Option<DefId>,
}

impl<'tcx> FieldExpr<'tcx> {
    /// Literals, constants, operators and casts over chains on a field of `self`, and
    /// constructors of `Self` over them.
    fn is_trivial(&self, expr: &'tcx Expr<'tcx>) -> bool {
        match expr.kind {
            ExprKind::Lit(_) => true,
            ExprKind::Binary(_, lhs, rhs) => self.is_trivial(lhs) && self.is_trivial(rhs),
            ExprKind::Unary(_, inner)
            | ExprKind::Cast(inner, _)
            | ExprKind::AddrOf(_, _, inner)
            | ExprKind::DropTemps(inner) => self.is_trivial(inner),
            ExprKind::Tup(parts) | ExprKind::Array(parts) => {
                parts.iter().all(|part| self.is_trivial(part))
            }
            ExprKind::Field(..) | ExprKind::MethodCall(..) => self.is_on_field(expr),
            ExprKind::Call(callee, args) => {
                self.is_self_ctor(callee) && args.iter().all(|arg| self.is_trivial(arg))
            }
            ExprKind::Path(ref qpath) => matches!(
                self.typeck.qpath_res(qpath, expr.hir_id),
                Res::Def(
                    DefKind::Const | DefKind::AssocConst | DefKind::Ctor(_, CtorKind::Const),
                    _
                )
            ),
            _ => false,
        }
    }

    /// A field of `self`, or a chain of field reads and method calls with trivial arguments
    /// that starts at one: `self.0`, `self.0.len()`, `self.0.iter().count()`.
    fn is_on_field(&self, expr: &'tcx Expr<'tcx>) -> bool {
        match expr.kind {
            ExprKind::Field(base, _) => self.is_receiver(base) || self.is_on_field(base),
            ExprKind::MethodCall(_, receiver, args, _) => {
                self.is_on_field(receiver) && args.iter().all(|arg| self.is_trivial(arg))
            }
            ExprKind::Unary(UnOp::Deref, inner) | ExprKind::AddrOf(_, _, inner) => {
                self.is_on_field(inner)
            }
            _ => false,
        }
    }

    fn is_receiver(&self, expr: &Expr<'_>) -> bool {
        let ExprKind::Path(hir::QPath::Resolved(None, path)) = expr.kind else {
            return false;
        };
        matches!(path.res, Res::Local(id) if Some(id) == self.receiver)
    }

    fn is_self_ctor(&self, callee: &Expr<'_>) -> bool {
        let ExprKind::Path(ref qpath) = callee.kind else {
            return false;
        };
        match self.typeck.qpath_res(qpath, callee.hir_id) {
            Res::SelfCtor(_) => true,
            Res::Def(DefKind::Ctor(CtorOf::Struct, _), ctor) => {
                Some(self.tcx.parent(ctor)) == self.adt
            }
            _ => false,
        }
    }
}

/// Whether the function returns `Option` or `Result`.
fn is_fallible(tcx: TyCtxt<'_>, owner: LocalDefId) -> bool {
    let output = tcx
        .fn_sig(owner)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder()
        .output();
    matches!(output.kind(), ty::Adt(def, _)
        if tcx.is_diagnostic_item(sym::Result, def.did()) || tcx.is_diagnostic_item(sym::Option, def.did()))
}

fn layer_type(
    tcx: TyCtxt<'_>,
    paths: &FilePathCache,
    key: &CanonicalKey,
    adt: DefId,
    derefs: &HashSet<DefId>,
) -> RawLayerType {
    let at = tcx.def_ident_span(adt).unwrap_or_else(|| tcx.def_span(adt));
    let (file, line, column) = paths.span_location(tcx, at);
    let def = tcx.adt_def(adt);
    RawLayerType {
        key: key.clone(),
        file,
        line,
        column,
        newtype: def.is_struct()
            && def.non_enum_variant().ctor_kind() == Some(CtorKind::Fn)
            && def.non_enum_variant().fields.len() == 1,
        deref: derefs.contains(&adt),
    }
}

fn impl_adt(tcx: TyCtxt<'_>, impl_did: DefId) -> Option<DefId> {
    let self_ty = tcx
        .type_of(impl_did)
        .instantiate_identity()
        .skip_normalization();
    match self_ty.kind() {
        ty::Adt(adt, _) => Some(adt.did()),
        _ => None,
    }
}

/// The layer of a function defined here: its inherent impl's self type, or its module.
fn own_layer(
    tcx: TyCtxt<'_>,
    keys: &KeyBuilder<'_, '_>,
    owner: LocalDefId,
) -> Option<(WireLayer, Option<DefId>)> {
    let parent = tcx.opt_local_parent(owner)?;
    match tcx.def_kind(owner) {
        DefKind::Fn if tcx.def_kind(parent) == DefKind::Mod => {
            let did = owner.to_def_id();
            let package = keys.package_for_def(did)?.to_owned();
            Some((
                WireLayer::Module {
                    package,
                    path: keys.module_path(did),
                },
                None,
            ))
        }
        DefKind::AssocFn if matches!(tcx.def_kind(parent), DefKind::Impl { of_trait: false }) => {
            let adt = impl_adt(tcx, parent.to_def_id())?;
            Some((WireLayer::Type(keys.key_for_def(adt)?), Some(adt)))
        }
        _ => None,
    }
}

/// The layer a forwarding target belongs to: its trait, its inherent impl's type, or its module.
fn target_layer(tcx: TyCtxt<'_>, keys: &KeyBuilder<'_, '_>, callee: DefId) -> Option<WireLayer> {
    if !keys.is_workspace_def(callee) {
        return None;
    }
    let parent = tcx.opt_parent(callee)?;
    match (tcx.def_kind(callee), tcx.def_kind(parent)) {
        (DefKind::Fn, DefKind::Mod) => Some(WireLayer::Module {
            package: keys.package_for_def(callee)?.to_owned(),
            path: keys.module_path(callee),
        }),
        (DefKind::AssocFn, DefKind::Trait) => Some(WireLayer::Trait(keys.key_for_def(parent)?)),
        (DefKind::AssocFn, DefKind::Impl { .. }) => {
            let adt = impl_adt(tcx, parent)?;
            Some(WireLayer::Type(keys.key_for_def(adt)?))
        }
        _ => None,
    }
}

/// An associated function without `self` that returns `Self`, `Result<Self, _>` or
/// `Option<Self>`: it builds the layer rather than forwarding through it.
fn is_constructor(tcx: TyCtxt<'_>, owner: LocalDefId, adt: DefId) -> bool {
    if tcx.associated_item(owner.to_def_id()).is_method() {
        return false;
    }
    let sig = tcx
        .fn_sig(owner)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder();
    let mut output = sig.output();
    loop {
        let ty::Adt(def, args) = output.kind() else {
            return false;
        };
        if def.did() == adt {
            return true;
        }
        let wrapper = [rustc_span::sym::Result, rustc_span::sym::Option]
            .into_iter()
            .any(|name| tcx.is_diagnostic_item(name, def.did()));
        match args.types().next() {
            Some(inner) if wrapper => output = inner,
            _ => return false,
        }
    }
}

/// Local types with a `Deref` or `DerefMut` impl.
fn deref_types(tcx: TyCtxt<'_>) -> HashSet<DefId> {
    let lang = tcx.lang_items();
    let wanted = [lang.deref_trait(), lang.deref_mut_trait()];
    let mut found = HashSet::new();
    for item_id in tcx.hir_crate_items(()).free_items() {
        let item = tcx.hir_item(item_id);
        if !matches!(
            item.kind,
            ItemKind::Impl(hir::Impl {
                of_trait: Some(_),
                ..
            })
        ) {
            continue;
        }
        let impl_did = item.owner_id.def_id.to_def_id();
        let Some(trait_ref) = tcx.impl_opt_trait_ref(impl_did) else {
            continue;
        };
        let trait_did = trait_ref.instantiate_identity().skip_normalization().def_id;
        if !wanted.contains(&Some(trait_did)) {
            continue;
        }
        if let Some(adt) = impl_adt(tcx, impl_did) {
            found.insert(adt);
        }
    }
    found
}

/// Whether the function can be named outside the module that defines it.
fn visible(tcx: TyCtxt<'_>, owner: LocalDefId) -> bool {
    match tcx.visibility(owner.to_def_id()) {
        ty::Visibility::Public => true,
        ty::Visibility::Restricted(module) => {
            module.to_def_id() != tcx.parent_module_from_def_id(owner).to_def_id()
        }
    }
}

fn is_ffi(tcx: TyCtxt<'_>, owner: LocalDefId, span: Span) -> bool {
    let extern_abi = tcx
        .hir_node_by_def_id(owner)
        .fn_sig()
        .is_some_and(|sig| sig.header.abi != rustc_abi::ExternAbi::Rust);
    extern_abi
        || attrs::is_entry_or_ffi(tcx, owner, tcx.item_name(owner.to_def_id()).as_str(), span)
}

fn forwards_to<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    models: &ActiveModels,
    owner: LocalDefId,
) -> Option<DefId> {
    let body = tcx.hir_body_owned_by(owner);
    let reader = Reader {
        tcx,
        keys,
        models,
        typeck: tcx.typeck(owner),
        params: body.params,
    };
    reader.target(body)
}

struct Reader<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    models: &'a ActiveModels,
    typeck: &'tcx TypeckResults<'tcx>,
    params: &'tcx [hir::Param<'tcx>],
}

impl<'tcx> Reader<'_, 'tcx> {
    /// The function a body only forwards to, passing its parameters (or `self`) unchanged:
    /// `self.repo.get_user(id)`, `self.repo.get_user(id).await?`, `Ok(store::load(path)?)`.
    fn target(&self, body: &'tcx Body<'tcx>) -> Option<DefId> {
        let mut value = body.value;
        if let ExprKind::Closure(closure) = value.kind
            && matches!(
                closure.kind,
                ClosureKind::Coroutine(CoroutineKind::Desugared(CoroutineDesugaring::Async, _))
            )
        {
            // `async fn`: the coroutine re-binds every parameter, then runs the written block.
            value = self.tcx.hir_body(closure.body).value;
            let ExprKind::Block(block, _) = value.kind else {
                return None;
            };
            value = peel_drop_temps(block.expr?);
        }
        let call = self.returned_call(self.returned(value)?)?;
        self.callee(call)
    }

    /// The one expression a block returns; `let x = <expr>; Ok(x)` returns `<expr>`.
    fn returned(&self, expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
        let ExprKind::Block(block, _) = expr.kind else {
            return Some(expr);
        };
        match (block.stmts, block.expr) {
            ([], Some(tail)) => self.returned(tail),
            ([stmt], None) => match stmt.kind {
                StmtKind::Expr(inner) | StmtKind::Semi(inner) => self.returned(inner),
                StmtKind::Let(_) | StmtKind::Item(_) => None,
            },
            ([stmt], Some(tail)) => {
                let StmtKind::Let(local) = stmt.kind else {
                    return None;
                };
                let PatKind::Binding(_, _, ident, None) = local.pat.kind else {
                    return None;
                };
                let init = local.init?;
                let mut tail = tail;
                loop {
                    tail = peel_drop_temps(tail);
                    match tail.kind {
                        ExprKind::Call(callee, [inner]) if self.is_wrapping_ctor(callee) => {
                            tail = inner;
                        }
                        ExprKind::MethodCall(_, receiver, [], _)
                            if self.is_std_method(tail, &["into"]) =>
                        {
                            tail = receiver;
                        }
                        _ => break,
                    }
                }
                (single_name(tail) == Some(ident.as_str())).then_some(init)
            }
            _ => None,
        }
    }

    /// Peels what only passes the call's result back: `?`, `.await`, `Ok(..)`, `Some(..)`,
    /// `.into()` and `.map_err(path)`.
    fn returned_call(&self, mut expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
        loop {
            expr = peel_drop_temps(expr);
            if let ExprKind::Ret(Some(inner)) = expr.kind {
                expr = inner;
                continue;
            }
            if let Some(inner) = peel_try_or_await(expr) {
                expr = inner;
                continue;
            }
            match expr.kind {
                ExprKind::Call(callee, [inner]) if self.is_wrapping_ctor(callee) => expr = inner,
                ExprKind::MethodCall(_, receiver, [], _) if self.is_std_method(expr, &["into"]) => {
                    expr = receiver;
                }
                ExprKind::MethodCall(_, receiver, [arg], _)
                    if self.is_std_method(expr, &["map_err"])
                        && matches!(arg.kind, ExprKind::Path(_)) =>
                {
                    expr = receiver;
                }
                ExprKind::Call(..) | ExprKind::MethodCall(..) => return Some(expr),
                _ => return None,
            }
        }
    }

    fn callee(&self, call: &'tcx Expr<'tcx>) -> Option<DefId> {
        match call.kind {
            ExprKind::MethodCall(_, receiver, args, _) => {
                let receiver = self.peel_guard(receiver);
                if !self.is_self_path(receiver) && !self.is_param(receiver) {
                    return None;
                }
                if !args.iter().all(|arg| self.is_passed(arg)) {
                    return None;
                }
                self.typeck.type_dependent_def_id(call.hir_id)
            }
            ExprKind::Call(callee, args) => {
                if !args.iter().all(|arg| self.is_passed(arg)) {
                    return None;
                }
                let ExprKind::Path(ref qpath) = callee.kind else {
                    return None;
                };
                match self.typeck.qpath_res(qpath, callee.hir_id) {
                    Res::Def(DefKind::Fn | DefKind::AssocFn, did) => Some(did),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The lock a receiver goes through, peeled: `self.repo.lock().await`,
    /// `self.repo.read().unwrap()` and `self.repo.write().expect("..")` give `self.repo`.
    fn peel_guard(&self, receiver: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
        let mut expr = peel_drop_temps(receiver);
        loop {
            if let Some(inner) = peel_try_or_await(expr) {
                expr = peel_drop_temps(inner);
                continue;
            }
            match expr.kind {
                ExprKind::MethodCall(_, inner, args, _)
                    if args.len() <= 1 && self.is_std_method(expr, &["unwrap", "expect"]) =>
                {
                    expr = peel_drop_temps(inner);
                }
                ExprKind::MethodCall(_, lock, [], _) if self.is_lock(expr) => return lock,
                _ => return receiver,
            }
        }
    }

    fn is_lock(&self, call: &Expr<'_>) -> bool {
        self.typeck
            .type_dependent_def_id(call.hir_id)
            .is_some_and(|did| {
                paths::matches(self.tcx, did, &STD_LOCKS)
                    || paths::lookup_set(self.tcx, did, &self.models.passthrough.locks).is_some()
            })
    }

    /// An argument that hands on a parameter, `self`, or a field of either unchanged.
    fn is_passed(&self, expr: &'tcx Expr<'tcx>) -> bool {
        let root = self.peel_fields(expr);
        self.is_param(root) || single_name(root) == Some("self")
    }

    fn peel_fields(&self, expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
        let mut expr = self.peel_arg(expr);
        while let ExprKind::Field(base, _) = expr.kind {
            expr = self.peel_arg(base);
        }
        expr
    }

    fn peel_arg(&self, mut expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
        loop {
            match expr.kind {
                ExprKind::AddrOf(_, _, inner) | ExprKind::Unary(UnOp::Deref, inner) => expr = inner,
                ExprKind::MethodCall(_, receiver, [], _)
                    if self.is_std_method(
                        expr,
                        &["clone", "into", "as_ref", "as_str", "as_deref", "to_owned"],
                    ) =>
                {
                    expr = receiver;
                }
                _ => return expr,
            }
        }
    }

    /// `self`, or a chain of field projections on it (`self.repo`, `self.inner.store`).
    fn is_self_path(&self, expr: &'tcx Expr<'tcx>) -> bool {
        single_name(self.peel_fields(expr)) == Some("self")
    }

    fn is_param(&self, expr: &Expr<'_>) -> bool {
        single_name(expr).is_some_and(|name| {
            name != "self"
                && self.params.iter().any(|param| {
                    matches!(
                        param.pat.kind,
                        PatKind::Binding(_, _, ident, None) if ident.as_str() == name
                    )
                })
        })
    }

    fn is_std_method(&self, call: &Expr<'_>, names: &[&str]) -> bool {
        is_std_method(self.tcx, self.typeck, call, names)
    }

    fn is_wrapping_ctor(&self, callee: &Expr<'_>) -> bool {
        let ExprKind::Path(ref qpath) = callee.kind else {
            return false;
        };
        let Res::Def(DefKind::Ctor(CtorOf::Variant, _), ctor) =
            self.typeck.qpath_res(qpath, callee.hir_id)
        else {
            return false;
        };
        let variant = self.tcx.parent(ctor);
        [LangItem::ResultOk, LangItem::OptionSome]
            .into_iter()
            .any(|item| self.tcx.is_lang_item(variant, item) || self.tcx.is_lang_item(ctor, item))
            && !self.keys.is_workspace_def(ctor)
    }
}

/// A call of a standard library method that `names` lists.
fn is_std_method(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    call: &Expr<'_>,
    names: &[&str],
) -> bool {
    typeck
        .type_dependent_def_id(call.hir_id)
        .is_some_and(|did| {
            matches!(tcx.crate_name(did.krate).as_str(), "core" | "alloc" | "std")
                && names.contains(&tcx.item_name(did).as_str())
        })
}

fn peel_drop_temps<'tcx>(mut expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
    while let ExprKind::DropTemps(inner) = expr.kind {
        expr = inner;
    }
    expr
}
