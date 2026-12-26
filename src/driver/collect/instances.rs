//! The type parameters of workspace items and the types code gives them: the instantiation
//! sets of `single-instantiation-generic`. Arguments come from the type checker, as written
//! in the code; nothing is monomorphized, so a parameter passed on to another generic is
//! recorded as that parameter.

use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use rustc_attr_ir::LangItem;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{CrateNum, DefId, LocalDefId};
use rustc_hir::{self as hir, Expr, ExprKind, ItemKind};
use rustc_middle::ty::adjustment::{Adjust, PointerCoercion};
use rustc_middle::ty::print::with_no_trimmed_paths;
use rustc_middle::ty::{
    self, AssocKind, Clause, GenericArgs, GenericParamDef, GenericParamDefKind, Ty, TyCtxt,
    TypeVisitableExt as _, elaborate,
};
use rustc_span::Span;

use korsai::wire::{
    CanonicalKey, CrateFacts, RawBoundSite, RawGenericParam, RawInstantiation, StableHash,
    WireArgKind, WireBoundKind, WireParam, WireTyArg,
};

use crate::keys::hash_arg;
use crate::paths;
use crate::walk::{Call, Collector, Cx, Function};

type FastKey<'tcx> = (DefId, u32, Ty<'tcx>, Option<LocalDefId>);

pub struct Instances<'tcx> {
    production: bool,
    fast_seen: HashSet<FastKey<'tcx>>,
    seen: BTreeSet<(WireParam, WireTyArg, Option<CanonicalKey>)>,
    instantiations: Vec<RawInstantiation>,
    params: Vec<RawGenericParam>,
    bounds_seen: BTreeSet<(CanonicalKey, WireBoundKind, Option<CanonicalKey>)>,
    bound_sites: Vec<RawBoundSite>,
}

/// Where arguments are found.
struct At {
    span: Span,
    module: Rc<[String]>,
    holder: Option<CanonicalKey>,
    holder_def: Option<LocalDefId>,
    test: bool,
}

impl<'tcx> Instances<'tcx> {
    pub fn new(production: bool) -> Self {
        Instances {
            production,
            fast_seen: HashSet::new(),
            seen: BTreeSet::new(),
            instantiations: Vec::new(),
            params: Vec::new(),
            bounds_seen: BTreeSet::new(),
            bound_sites: Vec::new(),
        }
    }

    /// The owning definition of a type parameter; a trait's `Self` is the trait's own.
    fn param_owner(tcx: TyCtxt<'_>, param: &GenericParamDef) -> DefId {
        if tcx.def_kind(param.def_id) == DefKind::TyParam {
            tcx.parent(param.def_id)
        } else {
            param.def_id
        }
    }

    /// A type parameter by the item that declares it; a trait's `Self` is the trait's own.
    fn param(cx: &Cx<'_, '_>, param: &GenericParamDef) -> Option<WireParam> {
        Self::param_by_owner(cx, Self::param_owner(cx.tcx, param), param.index)
    }

    fn param_by_owner(cx: &Cx<'_, '_>, owner: DefId, index: u32) -> Option<WireParam> {
        Some(WireParam {
            owner: cx.keys.key_for_def(owner)?,
            index,
        })
    }

    fn declare(&mut self, cx: &Cx<'_, '_>, def_id: DefId) {
        if !self.production {
            return;
        }
        for param in &cx.tcx.generics_of(def_id).own_params {
            if !matches!(
                param.kind,
                GenericParamDefKind::Type {
                    synthetic: false,
                    ..
                }
            ) {
                continue;
            }
            let Some(wire) = Self::param(cx, param) else {
                continue;
            };
            let (file, line, column) = cx.sites.definition(cx.tcx.def_span(param.def_id));
            let (closure_output, forwarded_only) = function_use(cx.tcx, def_id, param.index);
            self.params.push(RawGenericParam {
                param: wire,
                name: param.name.to_string(),
                file,
                line,
                column,
                closure_output,
                forwarded_only,
                picks_items: picks_items(cx.tcx, def_id, param.index),
            });
        }
    }

    /// The arguments of every workspace struct, enum, union and function item that `ty`
    /// names, at any depth.
    fn in_type(
        &self,
        cx: &Cx<'_, 'tcx>,
        context: DefId,
        holder_def: Option<LocalDefId>,
        ty: Ty<'tcx>,
        found: &mut Vec<(WireParam, WireTyArg, Option<FastKey<'tcx>>)>,
    ) {
        for part in ty.walk() {
            let Some(part) = part.as_type() else {
                continue;
            };
            match part.kind() {
                ty::Adt(adt, args) => self.of_item(cx, context, holder_def, adt.did(), args, found),
                ty::FnDef(def_id, args) => {
                    self.of_item(cx, context, holder_def, def_id, args.skip_binder(), found);
                }
                _ => {}
            }
        }
    }

    /// The arguments `args` give the type parameters of `def_id` and of its parents.
    fn of_item(
        &self,
        cx: &Cx<'_, 'tcx>,
        context: DefId,
        holder_def: Option<LocalDefId>,
        def_id: DefId,
        args: GenericArgs<'tcx>,
        found: &mut Vec<(WireParam, WireTyArg, Option<FastKey<'tcx>>)>,
    ) {
        if args.is_empty() || !cx.keys.is_workspace_def(def_id) {
            return;
        }
        let generics = cx.tcx.generics_of(def_id);
        for (index, arg) in args.iter().enumerate().take(generics.count()) {
            let Some(arg) = arg.as_type() else {
                continue;
            };
            if arg.references_error() || arg.has_infer() {
                continue;
            }
            let param = generics.param_at(index, cx.tcx);
            if !matches!(param.kind, GenericParamDefKind::Type { .. }) {
                continue;
            }
            let owner = Self::param_owner(cx.tcx, param);
            if matches!(arg.kind(), ty::Param(_)) {
                if let Some(wire_param) = Self::param_by_owner(cx, owner, param.index)
                    && let Some(wire_arg) = Self::argument(cx, context, arg)
                {
                    found.push((wire_param, wire_arg, None));
                }
            } else {
                let erased = cx.tcx.erase_and_anonymize_regions(arg);
                let fast_key = (owner, param.index, erased, holder_def);
                if self.fast_seen.contains(&fast_key) {
                    continue;
                }
                if let Some(wire_param) = Self::param_by_owner(cx, owner, param.index) {
                    let wire_arg = Self::concrete_argument(cx, erased);
                    found.push((wire_param, wire_arg, Some(fast_key)));
                }
            }
        }
    }

    fn argument(cx: &Cx<'_, 'tcx>, context: DefId, ty: Ty<'tcx>) -> Option<WireTyArg> {
        if ty.references_error() || ty.has_infer() {
            return None;
        }
        if let ty::Param(param) = ty.kind() {
            let generics = cx.tcx.generics_of(context);
            let index = param.index as usize;
            if index >= generics.count() {
                return Some(WireTyArg::Opaque);
            }
            let def = generics.param_at(index, cx.tcx);
            let named =
                def.name == param.name && matches!(def.kind, GenericParamDefKind::Type { .. });
            let wire = named.then(|| Self::param(cx, def)).flatten();
            return Some(wire.map_or(WireTyArg::Opaque, WireTyArg::Param));
        }
        Some(Self::concrete_argument(
            cx,
            cx.tcx.erase_and_anonymize_regions(ty),
        ))
    }

    fn concrete_argument(cx: &Cx<'_, 'tcx>, ty: Ty<'tcx>) -> WireTyArg {
        if ty.has_param() || ty.walk().any(|part| part.as_type().is_some_and(unnameable)) {
            return WireTyArg::Opaque;
        }
        let kind = match ty.kind() {
            _ if ty.is_unit() => WireArgKind::Unit,
            ty::Never => WireArgKind::Never,
            ty::Adt(adt, _) if adt.is_phantom_data() => WireArgKind::PhantomData,
            _ => WireArgKind::Named,
        };
        let key = match ty.peel_refs().kind() {
            ty::Adt(adt, _) => cx.keys.key_for_def(adt.did()),
            _ => None,
        };
        WireTyArg::Type {
            text: parenthesize_ref_dyn(&with_no_trimmed_paths!(ty.to_string())),
            hash: hash_arg(cx.tcx, StableHash::new(), ty.into()).finish(),
            key,
            kind,
        }
    }

    fn record(
        &mut self,
        cx: &mut Cx<'_, 'tcx>,
        at: &At,
        found: Vec<(WireParam, WireTyArg, Option<FastKey<'tcx>>)>,
    ) {
        let mut site = None;
        for (param, arg, fast_key) in found {
            if let Some(fk) = fast_key
                && self.fast_seen.contains(&fk)
            {
                continue;
            }
            let seen = (param, arg, at.holder.clone());
            if self.seen.contains(&seen) {
                if let Some(fk) = fast_key {
                    self.fast_seen.insert(fk);
                }
                continue;
            }
            if site.is_none() {
                site = cx.sites.position(at.span, &at.module, at.test);
            }
            let Some(site) = &site else {
                return;
            };
            let (param, arg, holder) = seen.clone();
            self.seen.insert(seen);
            if let Some(fk) = fast_key {
                self.fast_seen.insert(fk);
            }
            self.instantiations.push(RawInstantiation {
                param,
                arg,
                file: site.file.clone(),
                line: site.line,
                column: site.column,
                module: at.module.to_vec(),
                holder,
                test: at.test,
            });
        }
    }

    fn found_in(
        &self,
        cx: &Cx<'_, 'tcx>,
        context: DefId,
        holder_def: Option<LocalDefId>,
        types: impl IntoIterator<Item = Ty<'tcx>>,
    ) -> Vec<(WireParam, WireTyArg, Option<FastKey<'tcx>>)> {
        let mut found = Vec::new();
        for ty in types {
            self.in_type(cx, context, holder_def, ty, &mut found);
        }
        found
    }

    /// The types an item declares outside any body: fields, an alias, the type of a constant
    /// or a static, and an impl's header.
    fn item_types(&mut self, cx: &mut Cx<'_, 'tcx>, item: &'tcx hir::Item<'tcx>) {
        let local_did = item.owner_id.def_id;
        let def_id = local_did.to_def_id();
        let tcx = cx.tcx;
        let module: Rc<[String]> = cx.keys.module_path(def_id).into();
        let test = cx.scope.is_test();
        let at = |span: Span, holder: Option<CanonicalKey>, holder_def: Option<LocalDefId>| At {
            span,
            module: Rc::clone(&module),
            holder,
            holder_def,
            test,
        };
        match item.kind {
            ItemKind::Struct(..) | ItemKind::Enum(..) | ItemKind::Union(..) => {
                self.declare(cx, def_id);
                self.bounds(cx, def_id, test);
                for field in tcx.adt_def(def_id).all_fields() {
                    let ty = tcx
                        .type_of(field.did)
                        .instantiate_identity()
                        .skip_normalization();
                    let holder_def = field.did.as_local();
                    let found = self.found_in(cx, def_id, holder_def, [ty]);
                    if !found.is_empty() {
                        let place = at(
                            tcx.def_span(field.did),
                            cx.keys.key_for_def(field.did),
                            holder_def,
                        );
                        self.record(cx, &place, found);
                    }
                }
            }
            ItemKind::TyAlias(..) | ItemKind::Const(..) | ItemKind::Static(..) => {
                let ty = tcx
                    .type_of(def_id)
                    .instantiate_identity()
                    .skip_normalization();
                let found = self.found_in(cx, def_id, Some(local_did), [ty]);
                if !found.is_empty() {
                    let place = at(
                        tcx.def_span(def_id),
                        cx.keys.key_for_def(def_id),
                        Some(local_did),
                    );
                    self.record(cx, &place, found);
                }
            }
            ItemKind::Trait { .. } => self.bounds(cx, def_id, test),
            ItemKind::Impl(imp) => {
                self.bounds(cx, def_id, test);
                let self_ty = tcx
                    .type_of(def_id)
                    .instantiate_identity()
                    .skip_normalization();
                let mut found = Vec::new();
                self.in_type(cx, def_id, Some(local_did), self_ty, &mut found);
                if imp.of_trait.is_some() {
                    let trait_ref = tcx
                        .impl_trait_ref(def_id)
                        .instantiate_identity()
                        .skip_normalization();
                    self.of_item(
                        cx,
                        def_id,
                        Some(local_did),
                        trait_ref.def_id,
                        trait_ref.args,
                        &mut found,
                    );
                    for arg in trait_ref.args.types() {
                        self.in_type(cx, def_id, Some(local_did), arg, &mut found);
                    }
                }
                if !found.is_empty() {
                    let place = at(
                        tcx.def_span(def_id),
                        cx.keys.key_for_def(def_id),
                        Some(local_did),
                    );
                    self.record(cx, &place, found);
                }
            }
            _ => {}
        }
    }

    fn bound_site(&mut self, cx: &mut Cx<'_, '_>, at: &At, trait_id: DefId, kind: WireBoundKind) {
        let Some(trait_key) = cx.keys.key_for_def(trait_id) else {
            return;
        };
        let seen = (trait_key, kind, at.holder.clone());
        if self.bounds_seen.contains(&seen) {
            return;
        }
        let Some(site) = cx.sites.position(at.span, &at.module, at.test) else {
            return;
        };
        let (trait_key, kind, holder) = seen.clone();
        self.bounds_seen.insert(seen);
        self.bound_sites.push(RawBoundSite {
            trait_key,
            kind,
            file: site.file,
            line: site.line,
            column: site.column,
            module: at.module.to_vec(),
            holder,
            test: at.test,
        });
    }

    /// The workspace traits that the where clauses and inline bounds of `def_id` name, by the
    /// parameter they bound. A trait's `Self` bounds are its supertraits, not bound sites.
    fn bounds(&mut self, cx: &mut Cx<'_, 'tcx>, def_id: DefId, test: bool) {
        if !self.production {
            return;
        }
        let tcx = cx.tcx;
        let holder_def = def_id.as_local();
        let at = |span: Span, module: &Rc<[String]>, holder: Option<CanonicalKey>| At {
            span,
            module: Rc::clone(module),
            holder,
            holder_def,
            test,
        };
        let module: Rc<[String]> = cx.keys.module_path(def_id).into();
        let holder = cx.keys.key_for_def(def_id);
        let is_trait = tcx.def_kind(def_id) == DefKind::Trait;
        for &(clause, span) in tcx.clauses_of(def_id).clauses {
            let Some(trait_id) = workspace_trait(cx, clause) else {
                continue;
            };
            let self_ty = clause
                .as_trait_clause()
                .map(|bound| bound.skip_binder().self_ty());
            let kind = match self_ty.map(Ty::kind) {
                Some(ty::Param(param)) if is_trait && param.index == 0 => continue,
                Some(ty::Param(_)) => match self_ty.and_then(|ty| Self::argument(cx, def_id, ty)) {
                    Some(WireTyArg::Param(param)) => WireBoundKind::Param(param),
                    _ => WireBoundKind::Untracked,
                },
                _ => WireBoundKind::Untracked,
            };
            self.bound_site(cx, &at(span, &module, holder.clone()), trait_id, kind);
        }
        if is_trait {
            for assoc in tcx.associated_items(def_id).in_definition_order() {
                match assoc.kind {
                    AssocKind::Type { .. } => {
                        self.untracked_bounds(
                            cx,
                            assoc.def_id,
                            &at(tcx.def_span(assoc.def_id), &module, holder.clone()),
                        );
                    }
                    AssocKind::Fn { .. } => self.bounds(cx, assoc.def_id, test),
                    AssocKind::Const { .. } => {}
                }
            }
        }
    }

    /// The workspace traits that the bounds of an associated type or an opaque type name.
    fn untracked_bounds(&mut self, cx: &mut Cx<'_, '_>, def_id: DefId, at: &At) {
        if !self.production {
            return;
        }
        for &(clause, _) in cx.tcx.explicit_item_bounds(def_id).skip_binder() {
            if let Some(trait_id) = workspace_trait(cx, clause) {
                self.bound_site(cx, at, trait_id, WireBoundKind::Untracked);
            }
        }
    }

    /// Coercions of `expr` to `dyn Trait` of a workspace trait, by the type that becomes the
    /// trait object. Test code counts too: a test double may fill a `dyn Trait` only there.
    fn dyn_coercions(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        let Some(typeck) = cx.scope.typeck_of(expr.hir_id) else {
            return;
        };
        let Some(mut source) = typeck.expr_ty_opt(expr) else {
            return;
        };
        let context = typeck.hir_owner.def_id.to_def_id();
        for adjustment in typeck.expr_adjustments(expr) {
            if matches!(adjustment.kind, Adjust::Pointer(PointerCoercion::Unsize))
                && let Some((trait_id, object)) = unsized_into(source, adjustment.target)
                && cx.keys.is_workspace_def(trait_id)
            {
                let kind = WireBoundKind::Dyn(
                    Self::argument(cx, context, object).unwrap_or(WireTyArg::Opaque),
                );
                let at = Self::body_at(cx, expr.span);
                self.bound_site(cx, &at, trait_id, kind);
            }
            source = adjustment.target;
        }
    }

    fn body_at(cx: &Cx<'_, '_>, span: Span) -> At {
        At {
            span,
            module: Rc::clone(&cx.scope.module),
            holder: cx.scope.holder(),
            holder_def: cx.scope.holder_def(),
            test: cx.scope.is_test(),
        }
    }
}

/// Whether a bound of the type parameter `index` is a trait with an associated type or
/// constant, directly or through a supertrait: `R: Request` with `Request::METHOD`.
fn picks_items(tcx: TyCtxt<'_>, def_id: DefId, index: u32) -> bool {
    tcx.clauses_of(def_id).clauses.iter().any(|&(clause, _)| {
        clause.as_trait_clause().is_some_and(|bound| {
            let bound = bound.skip_binder();
            matches!(bound.self_ty().kind(), ty::Param(param) if param.index == index)
                && elaborate::supertrait_def_ids(tcx, bound.def_id()).any(|trait_id| {
                    tcx.associated_items(trait_id)
                        .in_definition_order()
                        .any(|item| !item.is_fn())
                })
        })
    })
}

/// How a function uses its type parameter `index`: as the return type of an `Fn*` bound and
/// nowhere in the inputs, or as a type argument of types of other crates only.
fn function_use(tcx: TyCtxt<'_>, def_id: DefId, index: u32) -> (bool, bool) {
    let Some(local) = def_id.as_local() else {
        return (false, false);
    };
    if !matches!(tcx.def_kind(def_id), DefKind::Fn | DefKind::AssocFn) {
        return (false, false);
    }
    let sig = tcx.instantiate_bound_regions_with_erased(
        tcx.fn_sig(def_id)
            .instantiate_identity()
            .skip_normalization(),
    );
    let in_inputs = sig
        .inputs()
        .iter()
        .any(|&ty| uses_param(tcx, def_id.krate, ty, index, ForeignArgs::Skip));
    let mut closure_output = false;
    let mut bare_bounds_only = true;
    for &(clause, _) in tcx.clauses_of(def_id).clauses {
        if let Some(projection) = clause.as_projection_clause() {
            let projection = projection.skip_binder();
            let is_output = tcx.is_lang_item(projection.def_id(), LangItem::FnOnceOutput);
            let names_param = projection
                .term
                .as_type()
                .is_some_and(|ty| matches!(ty.kind(), ty::Param(param) if param.index == index));
            if is_output && names_param {
                closure_output = true;
            } else if projection
                .projection_term
                .args
                .types()
                .any(|arg| uses_param(tcx, def_id.krate, arg, index, ForeignArgs::Count))
                || projection
                    .term
                    .as_type()
                    .is_some_and(|ty| uses_param(tcx, def_id.krate, ty, index, ForeignArgs::Count))
            {
                bare_bounds_only = false;
            }
        } else if let Some(bound) = clause.as_trait_clause() {
            let bound = bound.skip_binder();
            let on_param =
                matches!(bound.self_ty().kind(), ty::Param(param) if param.index == index);
            let lang = tcx.is_lang_item(bound.def_id(), LangItem::Sized)
                || tcx.is_lang_item(bound.def_id(), LangItem::Copy);
            let in_args = bound
                .trait_ref
                .args
                .types()
                .any(|arg| uses_param(tcx, def_id.krate, arg, index, ForeignArgs::Count));
            if (on_param && !lang) || (!on_param && in_args) {
                bare_bounds_only = false;
            }
        }
    }
    let closure_output = closure_output && !in_inputs;
    let in_signature = |foreign| {
        sig.inputs_and_output
            .iter()
            .any(|ty| uses_param(tcx, def_id.krate, ty, index, foreign))
    };
    let forwarded_only = bare_bounds_only
        && in_signature(ForeignArgs::Count)
        && !in_signature(ForeignArgs::Skip)
        && (!tcx.has_typeck_results(local)
            || !tcx
                .typeck(local)
                .node_types()
                .items()
                .any(|(_, &ty)| uses_param(tcx, def_id.krate, ty, index, ForeignArgs::Skip)));
    (closure_output, forwarded_only)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ForeignArgs {
    Count,
    Skip,
}

/// Whether `ty` names the type parameter `index`. With `Skip`, the arguments of a type that
/// another crate than the standard library and `own` defines do not count.
fn uses_param<'tcx>(
    tcx: TyCtxt<'tcx>,
    own: CrateNum,
    ty: Ty<'tcx>,
    index: u32,
    foreign: ForeignArgs,
) -> bool {
    let mut walk = ty.walk();
    while let Some(arg) = walk.next() {
        let Some(part) = arg.as_type() else {
            continue;
        };
        match part.kind() {
            ty::Param(param) if param.index == index => return true,
            ty::Adt(adt, _) if foreign == ForeignArgs::Skip && other_crate(tcx, own, adt.did()) => {
                walk.skip_current_subtree();
            }
            ty::Closure(..) | ty::CoroutineClosure(..) if foreign == ForeignArgs::Skip => {
                walk.skip_current_subtree();
            }
            ty::Alias(_, alias)
                if foreign == ForeignArgs::Skip
                    && matches!(alias.kind, ty::Opaque { def_id } if other_crate(tcx, own, def_id)) =>
            {
                walk.skip_current_subtree();
            }
            _ => {}
        }
    }
    false
}

fn other_crate(tcx: TyCtxt<'_>, own: CrateNum, def_id: DefId) -> bool {
    def_id.krate != own && !paths::is_std_crate(tcx, def_id.krate)
}

/// A type that code cannot write down, so no parameter can be replaced by it.
fn unnameable(ty: Ty<'_>) -> bool {
    matches!(
        ty.kind(),
        ty::Closure(..)
            | ty::Coroutine(..)
            | ty::CoroutineClosure(..)
            | ty::CoroutineWitness(..)
            | ty::FnDef(..)
            | ty::Alias(..)
    )
}

fn workspace_trait(cx: &Cx<'_, '_>, clause: Clause<'_>) -> Option<DefId> {
    let trait_id = clause.as_trait_clause()?.skip_binder().def_id();
    cx.keys.is_workspace_def(trait_id).then_some(trait_id)
}

/// The workspace-visible trait of the `dyn` that an unsizing coercion from `source` to
/// `target` makes, and the type that becomes the trait object.
fn unsized_into<'tcx>(source: Ty<'tcx>, target: Ty<'tcx>) -> Option<(DefId, Ty<'tcx>)> {
    match (source.kind(), target.kind()) {
        (ty::Dynamic(..), ty::Dynamic(..)) => None,
        (_, ty::Dynamic(preds, ..)) => Some((preds.principal_def_id()?, source)),
        (ty::Ref(_, from, _), ty::Ref(_, to, _)) | (ty::RawPtr(from, _), ty::RawPtr(to, _)) => {
            unsized_into(from, to)
        }
        (ty::Adt(from_adt, from), ty::Adt(to_adt, to)) if from_adt.did() == to_adt.did() => from
            .types()
            .zip(to.types())
            .filter(|(from, to)| from != to)
            .find_map(|(from, to)| unsized_into(from, to)),
        _ => None,
    }
}

/// Parenthesizes multi-bound trait objects directly behind `&`, `&mut`, `*const`, or `*mut`
/// so suggested types like `&mut (dyn AsyncRead + Unpin)` are valid Rust syntax.
fn parenthesize_ref_dyn(text: &str) -> String {
    if !text.contains("dyn ") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut i = 0;
    while i < text.len() {
        if let Some(after_prefix) = ref_or_ptr_prefix(text, i)
            && text[after_prefix..].starts_with("dyn ")
        {
            out.push_str(&text[i..after_prefix]);
            let end = dyn_type_end(text, after_prefix);
            let inner = parenthesize_ref_dyn(&text[after_prefix..end]);
            if has_top_level_plus(&inner) {
                out.push('(');
                out.push_str(&inner);
                out.push(')');
            } else {
                out.push_str(&inner);
            }
            i = end;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn ref_or_ptr_prefix(text: &str, start: usize) -> Option<usize> {
    let rest = &text[start..];
    if rest.starts_with("&mut ") {
        return Some(start + 5);
    }
    if rest.starts_with("*const ") {
        return Some(start + 7);
    }
    if rest.starts_with("*mut ") {
        return Some(start + 5);
    }
    if let Some(after_amp) = rest.strip_prefix('&') {
        if let Some(after_tick) = after_amp.strip_prefix('\'') {
            let ident_len = after_tick
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if ident_len > 0 {
                let after_lt = &after_tick[ident_len..];
                if after_lt.starts_with(" mut ") {
                    return Some(start + 2 + ident_len + 5);
                }
                if after_lt.starts_with(' ') {
                    return Some(start + 2 + ident_len + 1);
                }
            }
        }
        return Some(start + 1);
    }
    None
}

fn dyn_type_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth: usize = 0;
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'-' && bytes.get(j + 1) == Some(&b'>') {
            j += 2;
            continue;
        }
        match bytes[j] {
            b'(' | b'[' | b'<' => depth += 1,
            b')' | b']' | b'>' => {
                if depth == 0 {
                    return j;
                }
                depth -= 1;
            }
            b',' | b';' if depth == 0 => return j,
            _ => {}
        }
        j += 1;
    }
    bytes.len()
}

fn has_top_level_plus(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut depth: usize = 0;
    let mut j = 0;
    while j < bytes.len() {
        if bytes[j] == b'-' && bytes.get(j + 1) == Some(&b'>') {
            j += 2;
            continue;
        }
        match bytes[j] {
            b'(' | b'[' | b'<' => depth += 1,
            b')' | b']' | b'>' => depth = depth.saturating_sub(1),
            b' ' if depth == 0 && bytes.get(j..j + 3) == Some(b" + ") => return true,
            _ => {}
        }
        j += 1;
    }
    false
}

impl<'tcx> Collector<'tcx> for Instances<'tcx> {
    fn top_item(&mut self, cx: &mut Cx<'_, 'tcx>, item: &'tcx hir::Item<'tcx>, generated: bool) {
        if !generated {
            self.item_types(cx, item);
        }
    }

    fn function(&mut self, cx: &mut Cx<'_, 'tcx>, function: &Function<'_, 'tcx>) {
        if function.key.is_none() {
            return;
        }
        let def_id = function.def_id.to_def_id();
        self.declare(cx, def_id);
        let tcx = cx.tcx;
        let sig = tcx.instantiate_bound_regions_with_erased(
            tcx.fn_sig(def_id)
                .instantiate_identity()
                .skip_normalization(),
        );
        let at = Self::body_at(cx, tcx.def_span(def_id));
        let found = self.found_in(cx, def_id, at.holder_def, sig.inputs_and_output.iter());
        if !found.is_empty() {
            self.record(cx, &at, found);
        }
        if !self.production {
            return;
        }
        if !matches!(tcx.def_kind(tcx.parent(def_id)), DefKind::Trait) {
            self.bounds(cx, def_id, at.test);
        }
        for part in sig.output().walk() {
            if let Some(ty) = part.as_type()
                && let ty::Alias(_, alias) = ty.kind()
                && let ty::Opaque { def_id: opaque } = alias.kind
            {
                self.untracked_bounds(cx, opaque, &at);
            }
        }
    }

    fn call(&mut self, cx: &mut Cx<'_, 'tcx>, call: &Call<'tcx>) {
        let args_at = match call.expr.kind {
            ExprKind::Call(callee, _) => callee.hir_id,
            _ => call.expr.hir_id,
        };
        let Some(typeck) = cx.scope.typeck_of(args_at) else {
            return;
        };
        let Some(args) = typeck.node_args_opt(args_at) else {
            return;
        };
        let context = typeck.hir_owner.def_id.to_def_id();
        let holder_def = cx.scope.holder_def();
        let mut found = Vec::new();
        self.of_item(cx, context, holder_def, call.def_id, args, &mut found);
        for arg in args.types() {
            self.in_type(cx, context, holder_def, arg, &mut found);
        }
        if !found.is_empty() {
            let at = Self::body_at(cx, call.span);
            self.record(cx, &at, found);
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        self.dyn_coercions(cx, expr);
        let Some(typeck) = cx.scope.typeck_of(expr.hir_id) else {
            return;
        };
        let Some(ty) = typeck.expr_ty_opt(expr) else {
            return;
        };
        let context = typeck.hir_owner.def_id.to_def_id();
        let found = self.found_in(cx, context, cx.scope.holder_def(), [ty]);
        if !found.is_empty() {
            let at = Self::body_at(cx, expr.span);
            self.record(cx, &at, found);
        }
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        let mut params = self.params;
        params.sort_by(|a, b| a.param.cmp(&b.param));
        params.dedup_by(|a, b| a.param == b.param);
        facts.generic_params = params;
        facts.instantiations = self.instantiations;
        facts.bound_sites = self.bound_sites;
    }
}

#[cfg(test)]
mod tests {
    use super::parenthesize_ref_dyn;

    #[test]
    fn parenthesizes_multi_bound_dyn_in_refs_and_ptrs() {
        assert_eq!(
            parenthesize_ref_dyn("&mut dyn tokio::io::AsyncRead + std::marker::Unpin"),
            "&mut (dyn tokio::io::AsyncRead + std::marker::Unpin)"
        );
        assert_eq!(
            parenthesize_ref_dyn("&dyn Foo + Send + Sync"),
            "&(dyn Foo + Send + Sync)"
        );
        assert_eq!(parenthesize_ref_dyn("&dyn Foo"), "&dyn Foo");
        assert_eq!(
            parenthesize_ref_dyn("&mut (dyn Foo + Send)"),
            "&mut (dyn Foo + Send)"
        );
        assert_eq!(
            parenthesize_ref_dyn("std::option::Option<&mut dyn A + B>"),
            "std::option::Option<&mut (dyn A + B)>"
        );
        assert_eq!(
            parenthesize_ref_dyn("std::boxed::Box<dyn A + B>"),
            "std::boxed::Box<dyn A + B>"
        );
        assert_eq!(
            parenthesize_ref_dyn("&dyn std::iter::Iterator<Item = Box<dyn A + B>>"),
            "&dyn std::iter::Iterator<Item = Box<dyn A + B>>"
        );
        assert_eq!(
            parenthesize_ref_dyn("(&mut dyn A + B, *const dyn C + D)"),
            "(&mut (dyn A + B), *const (dyn C + D))"
        );
        assert_eq!(parenthesize_ref_dyn("&&mut dyn A + B"), "&&mut (dyn A + B)");
        assert_eq!(
            parenthesize_ref_dyn("for<'a> fn(&'a mut dyn A + B) -> &dyn C + D"),
            "for<'a> fn(&'a mut (dyn A + B)) -> &(dyn C + D)"
        );
    }
}
