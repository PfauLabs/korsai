//! `unshared-pointer` facts: where the crate makes an `Rc` or `Arc`, and which of these types
//! it gives a second owner, or hands to code that may.
//!
//! A pointer is known by its type, so one clone of an `Arc<Config>` speaks for all of them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rustc_attr_ir::LangItem;
use rustc_hir::def::{CtorKind, DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{AnonConst, Expr, ExprKind};
use rustc_infer::infer::TyCtxtInferExt as _;
use rustc_infer::traits::{Obligation, ObligationCause};
use rustc_middle::hir::nested_filter;
use rustc_middle::traits::ImplSource;
use rustc_middle::ty::adjustment::{Adjust, PointerCoercion};
use rustc_middle::ty::print::{
    with_no_trimmed_paths, with_no_visible_paths, with_resolve_crate_name,
};
use rustc_middle::ty::{self, GenericArgs, Ty, TyCtxt, TypeVisitableExt as _, TypeckResults};
use rustc_span::{Span, sym};
use rustc_trait_selection::traits::{SelectionContext, supertraits};

use korsai::wire::{CrateFacts, RawNewPointer, RawPointerType};

use crate::files::{FilePathCache, span_end};
use crate::hir_util::is_macro_expansion;
use crate::keys::KeyBuilder;

/// Functions of the standard library that make a pointer of their own.
const MAKERS: [&str; 7] = [
    "new",
    "pin",
    "from",
    "into",
    "default",
    "from_iter",
    "collect",
];

/// How far a chain of trait implementations is followed.
const MAX_DEPTH: usize = 10;

pub fn extract<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    paths: &FilePathCache,
    production: bool,
    facts: &mut CrateFacts,
) {
    let mut pass = Pointers {
        tcx,
        keys,
        paths,
        production,
        held: HashMap::new(),
        signatures: HashMap::new(),
        body: None,
        new: Vec::new(),
        shared: BTreeSet::new(),
        exposed: BTreeSet::new(),
        coercions: BTreeSet::new(),
        implementations: HashSet::new(),
    };
    for id in tcx.hir_crate_items(()).definitions() {
        pass.definition(id);
    }
    for owner in tcx.hir_body_owners() {
        if tcx.is_typeck_child(owner.to_def_id()) || !tcx.has_typeck_results(owner) {
            continue;
        }
        let typeck = tcx.typeck(owner);
        pass.body = Some((owner, typeck));
        pass.visit_body(tcx.hir_body_owned_by(owner));
    }
    facts.new_pointers = pass.new;
    let mut types: BTreeMap<String, RawPointerType> = BTreeMap::new();
    for key in pass.shared {
        types.entry(key).or_default().shared = true;
    }
    for key in pass.exposed {
        types.entry(key).or_default().exposed = true;
    }
    for (from, to) in pass.coercions {
        types.entry(from).or_default().becomes.push(to);
    }
    facts.pointer_types = types
        .into_iter()
        .map(|(key, pointer)| RawPointerType { key, ..pointer })
        .collect();
}

struct Pointers<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    paths: &'a FilePathCache,
    production: bool,
    held: HashMap<Ty<'tcx>, Rc<BTreeSet<String>>>,
    /// Whether the signature of a function names a pointer.
    signatures: HashMap<DefId, bool>,
    body: Option<(LocalDefId, &'tcx TypeckResults<'tcx>)>,
    new: Vec<RawNewPointer>,
    shared: BTreeSet<String>,
    exposed: BTreeSet<String>,
    coercions: BTreeSet<(String, String)>,
    /// Bounds whose implementation was looked at.
    implementations: HashSet<ty::TraitRef<'tcx>>,
}

/// Where a function or type comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Standard,
    Workspace,
    Foreign,
}

impl<'tcx> Visitor<'tcx> for Pointers<'_, 'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> TyCtxt<'tcx> {
        self.tcx
    }

    /// A constant with types of its own, visited as a body of its own.
    fn visit_anon_const(&mut self, _constant: &'tcx AnonConst) {}

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if let Some((owner, typeck)) = self.body {
            self.expr(owner, typeck, expr);
        }
        intravisit::walk_expr(self, expr);
    }
}

impl<'tcx> Pointers<'_, 'tcx> {
    fn expr(
        &mut self,
        owner: LocalDefId,
        typeck: &'tcx TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
    ) {
        let mut from = typeck.expr_ty_opt(expr);
        for adjustment in typeck.expr_adjustments(expr) {
            if matches!(adjustment.kind, Adjust::Pointer(PointerCoercion::Unsize))
                && let Some(from) = from
            {
                self.coerced(owner, from, adjustment.target);
            }
            from = Some(adjustment.target);
        }
        match &expr.kind {
            ExprKind::Cast(inner, _) => {
                if let (Some(from), Some(to)) =
                    (typeck.expr_ty_opt(inner), typeck.expr_ty_opt(expr))
                {
                    self.coerced(owner, from, to);
                }
            }
            ExprKind::Path(qpath) => {
                if let Res::Def(
                    DefKind::Fn | DefKind::AssocFn | DefKind::Ctor(_, CtorKind::Fn),
                    used,
                ) = typeck.qpath_res(qpath, expr.hir_id)
                {
                    self.used(owner, used, typeck.node_args(expr.hir_id));
                }
            }
            ExprKind::MethodCall(..) => {
                if let Some(used) = typeck.type_dependent_def_id(expr.hir_id) {
                    self.used(owner, used, typeck.node_args(expr.hir_id));
                    self.made(owner, typeck, expr, used);
                }
            }
            ExprKind::Call(callee, args) => {
                if let ExprKind::Path(qpath) = &callee.kind
                    && let Res::Def(DefKind::AssocFn, used) = typeck.qpath_res(qpath, callee.hir_id)
                {
                    self.made(owner, typeck, expr, used);
                    // The `into_iter` of a `for` loop comes without its type arguments.
                    if typeck.node_args_opt(callee.hir_id).is_none()
                        && let (Some(looped), [value]) = (self.tcx.trait_of_assoc(used), args)
                        && self.tcx.generics_of(looped).count() == 1
                    {
                        let value = typeck.expr_ty_adjusted(value);
                        let bound = ty::TraitRef::new(self.tcx, looped, [value]);
                        self.implementation(owner, bound);
                    }
                }
            }
            // Overloaded operators.
            ExprKind::Binary(..)
            | ExprKind::AssignOp(..)
            | ExprKind::Unary(..)
            | ExprKind::Index(..) => {
                if let Some(used) = typeck.type_dependent_def_id(expr.hir_id) {
                    self.used(owner, used, typeck.node_args(expr.hir_id));
                }
            }
            ExprKind::Struct(qpath, ..) => {
                if let Some(ty) = typeck.expr_ty_opt(expr)
                    && let ty::Adt(adt, args) = ty.kind()
                    && !adt.is_union()
                {
                    // `impl<T: Clone> Drop for Holder<T>` may use the bound without a call.
                    self.clone_bounds(owner, adt.did(), args);
                    let variant = adt.variant_of_res(typeck.qpath_res(qpath, expr.hir_id));
                    let origin = self.origin(adt.did());
                    for field in &variant.fields {
                        let declared = self.declared(field.did);
                        self.passes(origin, declared, args);
                    }
                }
            }
            _ => {}
        }
    }

    fn declared(&self, item: DefId) -> Ty<'tcx> {
        self.tcx
            .type_of(item)
            .instantiate_identity()
            .skip_normalization()
    }

    fn origin(&self, item: DefId) -> Origin {
        if matches!(
            self.tcx.crate_name(item.krate).as_str(),
            "core" | "alloc" | "std"
        ) {
            Origin::Standard
        } else if self.keys.is_workspace_def(item) {
            Origin::Workspace
        } else {
            Origin::Foreign
        }
    }

    fn coerced(&mut self, owner: LocalDefId, from: Ty<'tcx>, to: Ty<'tcx>) {
        self.behind_dyn(owner, from, to);
        let nameless = parts(self.tcx, to)
            .into_iter()
            .any(|part| pointee(self.tcx, part).is_some() && self.key(part).is_none());
        let (from, to) = (self.held(from), self.held(to));
        if nameless {
            // An `Arc<dyn AsRef<[T]>>` of generic code: whether it is shared does not show.
            self.shared.extend(from.iter().cloned());
        } else if from != to {
            for from in from.iter() {
                for to in to.iter().filter(|&to| to != from) {
                    self.coercions.insert((from.clone(), to.clone()));
                }
            }
        }
    }

    /// Records a call that makes an `Rc` or `Arc` in code written by hand.
    fn made(
        &mut self,
        owner: LocalDefId,
        typeck: &'tcx TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
        used: DefId,
    ) {
        if !self.production
            || is_macro_expansion(expr.span)
            || self.origin(used) != Origin::Standard
            || !MAKERS.contains(&self.tcx.item_name(used).as_str())
        {
            return;
        }
        let Some(ty) = typeck.expr_ty_opt(expr) else {
            return;
        };
        let (Some(pointee), Some(key)) = (pointee(self.tcx, ty), self.key(ty)) else {
            return;
        };
        self.push_new(owner, expr.span, ty, pointee, key);
    }

    fn push_new(
        &mut self,
        owner: LocalDefId,
        span: Span,
        ty: Ty<'tcx>,
        pointee: Ty<'tcx>,
        key: String,
    ) {
        let (Some(file), line, column) = self.paths.span_location(self.tcx, span) else {
            return;
        };
        let owner = owner.to_def_id();
        self.new.push(RawNewPointer {
            file,
            line,
            column,
            end: span_end(self.tcx, span),
            module: self.keys.module_path(owner),
            holder: self.keys.holder(owner),
            key,
            ty: format!("{}<{}>", self.pointer_name(ty), self.text(pointee)),
            pointee: self.text(pointee),
            is_unsized: matches!(pointee.kind(), ty::Str | ty::Slice(_) | ty::Dynamic(..)),
        });
    }

    fn pointer_name(&self, ty: Ty<'tcx>) -> &'static str {
        match ty.kind() {
            ty::Adt(adt, _) if self.tcx.is_diagnostic_item(sym::Rc, adt.did()) => "Rc",
            _ => "Arc",
        }
    }

    /// `ty` without the arguments that nobody writes.
    fn text(&self, ty: Ty<'tcx>) -> String {
        if ty.is_closure() {
            return "closure".to_owned();
        }
        crate::types::text(self.tcx, ty)
            .replace(", RandomState>", ">")
            .replace(", DefaultHashBuilder>", ">")
            .replace("RawMutex, ", "")
            .replace("RawRwLock, ", "")
    }

    /// What naming the function `used` with `args` may do to the pointers in its types.
    fn used(&mut self, owner: LocalDefId, used: DefId, args: GenericArgs<'tcx>) {
        let tcx = self.tcx;
        if !args.types().any(|ty| self.reaches(ty)) && !self.mentions(used) {
            return;
        }
        self.clone_bounds(owner, used, args);
        let origin = self.origin(used);
        if let Some(owner) = tcx.inherent_impl_of_assoc(used)
            && let of = tcx
                .type_of(owner)
                .instantiate(tcx, args)
                .skip_normalization()
            && pointee(tcx, of).is_some()
        {
            // `Arc::downgrade`, `Arc::ptr_eq`, `Arc::try_unwrap`: all of them are for a value
            // that may have several owners.
            if !MAKERS.contains(&tcx.item_name(used).as_str()) {
                self.share(of);
            }
            return;
        }
        if origin == Origin::Foreign {
            for ty in args.types().filter(|&ty| pointee(tcx, ty).is_some()) {
                self.share(ty);
            }
        }
        if let Some(conversion) = tcx.trait_of_assoc(used)
            && (tcx.is_diagnostic_item(sym::From, conversion)
                || tcx.is_diagnostic_item(sym::Into, conversion))
        {
            // `Waker::from(arc)` takes the pointer for good.
            let types: Vec<Ty<'tcx>> = args.types().collect();
            if let &[left, right] = types.as_slice() {
                let (left, right) = (self.held(left), self.held(right));
                if left != right {
                    let is_from = tcx.is_diagnostic_item(sym::From, conversion);
                    let source = if is_from { right } else { left };
                    self.shared.extend(source.iter().cloned());
                }
            }
            return;
        }
        let signature = tcx
            .fn_sig(used)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder();
        for declared in signature.inputs_and_output {
            self.passes(origin, declared, args);
        }
    }

    /// A value of the declared type changes hands. What a library does with a pointer it asks
    /// for is unknown; what a generic function of the workspace does with an `Arc<T>` shows
    /// under that name, not under the type that `T` stands for.
    fn passes(&mut self, origin: Origin, declared: Ty<'tcx>, args: GenericArgs<'tcx>) {
        if !self.mentions_pointer(declared) {
            return;
        }
        for part in parts(self.tcx, declared) {
            if pointee(self.tcx, part).is_some()
                && (origin != Origin::Workspace || part.has_param())
            {
                let actual = ty::EarlyBinder::bind(self.tcx, part)
                    .instantiate(self.tcx, args)
                    .skip_normalization();
                self.share(actual);
            }
        }
    }

    fn mentions_pointer(&self, ty: Ty<'tcx>) -> bool {
        parts(self.tcx, ty)
            .into_iter()
            .any(|part| pointee(self.tcx, part).is_some())
    }

    fn mentions(&mut self, function: DefId) -> bool {
        if let Some(&known) = self.signatures.get(&function) {
            return known;
        }
        let mentions = self
            .tcx
            .fn_sig(function)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder()
            .inputs_and_output
            .iter()
            .any(|ty| self.mentions_pointer(ty));
        self.signatures.insert(function, mentions);
        mentions
    }

    /// Marks what a `T: Clone` bound of `used`, written or implied, lets it copy.
    fn clone_bounds(&mut self, owner: LocalDefId, used: DefId, args: GenericArgs<'tcx>) {
        let tcx = self.tcx;
        let env = ty::TypingEnv::non_body_analysis(tcx, owner);
        let mut stack: Vec<ty::Clause<'tcx>> = tcx
            .clauses_of(used)
            .instantiate_identity(tcx)
            .clauses
            .iter()
            .map(|clause| clause.skip_normalization())
            .collect();
        let mut seen = HashSet::new();
        while let Some(clause) = stack.pop() {
            let Some(bound) = clause.as_trait_clause() else {
                continue;
            };
            if !seen.insert(clause) {
                continue;
            }
            let bound = bound.map_bound(|bound| bound.trait_ref);
            for (implied, _) in tcx
                .explicit_super_clauses_of(bound.def_id())
                .iter_identity_copied()
                .map(ty::Unnormalized::skip_normalization)
            {
                stack.push(implied.instantiate_supertrait(tcx, bound));
            }
            if !self.copies(bound.def_id()) {
                let actual =
                    ty::EarlyBinder::bind(tcx, tcx.instantiate_bound_regions_with_erased(bound))
                        .instantiate(tcx, args)
                        .skip_normalization();
                self.implementation(owner, actual);
                continue;
            }
            let actual = ty::EarlyBinder::bind(tcx, bound.skip_binder().self_ty())
                .instantiate(tcx, args)
                .skip_normalization();
            let actual = tcx.erase_and_anonymize_regions(actual);
            match tcx.try_normalize_erasing_regions(env, ty::Unnormalized::new(actual)) {
                Ok(actual) => self.share(actual),
                // `I::Item: Clone` with an unknown item.
                Err(_) => args.types().for_each(|ty| self.share(ty)),
            }
        }
    }

    fn copies(&self, bound: DefId) -> bool {
        Some(bound) == self.tcx.lang_items().clone_trait()
            || self.tcx.item_name(bound).as_str() == "ToOwned"
    }

    /// Once a value is a `dyn Trait`, its methods run without being named.
    fn behind_dyn(&mut self, owner: LocalDefId, from: Ty<'tcx>, to: Ty<'tcx>) {
        let (Some(from), Some(to)) = (inside(from), inside(to)) else {
            return;
        };
        let ty::Dynamic(object, ..) = to.kind() else {
            // `Pin<Box<T>>`
            if from != to {
                self.behind_dyn(owner, from, to);
            }
            return;
        };
        let Some(object) = object.principal() else {
            return;
        };
        let object = object.with_self_ty(self.tcx, from);
        for bound in supertraits(self.tcx, object).collect::<Vec<_>>() {
            let bound = bound.skip_normalization();
            self.implementation(owner, self.tcx.instantiate_bound_regions_with_erased(bound));
        }
    }

    /// Marks the pointers that the implementation behind `wanted` may copy: the `T: Clone` of
    /// `impl<T: Clone> Source for Slot<T>` is not in the signature of a call to `get`.
    fn implementation(&mut self, owner: LocalDefId, wanted: ty::TraitRef<'tcx>) {
        let tcx = self.tcx;
        let env = ty::TypingEnv::non_body_analysis(tcx, owner);
        // A closure's own lifetimes, which the selection does not take.
        if wanted.has_escaping_bound_vars() {
            return self.share_all(wanted);
        }
        let wanted = tcx.erase_and_anonymize_regions(wanted);
        let Ok(wanted) = tcx.try_normalize_erasing_regions(env, ty::Unnormalized::new(wanted))
        else {
            return self.share_all(wanted);
        };
        if !wanted.args.types().any(|ty| self.reaches(ty)) || !self.implementations.insert(wanted) {
            return;
        }
        let infcx = tcx.infer_ctxt().build(ty::TypingMode::non_body_analysis());
        let mut stack = vec![(wanted, 0)];
        while let Some((bound, depth)) = stack.pop() {
            let bound = infcx.deeply_resolve_ignoring_regions(bound);
            if self.copies(bound.def_id) {
                if bound.self_ty().has_infer() {
                    return self.share_all(wanted);
                }
                self.share(bound.self_ty());
                continue;
            }
            // Neither `Send` nor `Sized` has code.
            if tcx.trait_is_auto(bound.def_id) || tcx.is_lang_item(bound.def_id, LangItem::Sized) {
                continue;
            }
            let obligation = Obligation::new(tcx, ObligationCause::dummy(), env.param_env, bound);
            let Ok(Some(source)) = SelectionContext::new(&infcx).select(&obligation) else {
                // A bound with unknown types, or one that only holds for certain lifetimes.
                self.share_all(bound);
                continue;
            };
            // `Send`, closures and the like come without code that somebody wrote.
            let ImplSource::UserDefined(written) = &source else {
                continue;
            };
            let args = infcx.deeply_resolve_ignoring_regions(written.args);
            let origin = self.origin(written.impl_def_id);
            if origin != Origin::Standard {
                let header = tcx.impl_trait_ref(written.impl_def_id).skip_binder();
                for part in header.args.types() {
                    self.passes(origin, part, args);
                }
            }
            if depth > MAX_DEPTH {
                return self.share_all(wanted);
            }
            stack.extend(
                tcx.clauses_of(written.impl_def_id)
                    .instantiate(tcx, args)
                    .clauses
                    .into_iter()
                    .filter_map(|clause| clause.skip_normalization().as_trait_clause())
                    .map(|bound| tcx.instantiate_bound_regions_with_erased(bound))
                    .map(|bound| (bound.trait_ref, depth + 1)),
            );
        }
    }

    fn share_all(&mut self, bound: ty::TraitRef<'tcx>) {
        for ty in bound.args.types().flat_map(crate::types::parts) {
            self.share(ty);
        }
    }

    /// Whether a `ty` holds pointers, or refers to something that does.
    fn reaches(&mut self, ty: Ty<'tcx>) -> bool {
        parts(self.tcx, ty)
            .into_iter()
            .any(|part| !self.held(part).is_empty())
    }

    fn share(&mut self, ty: Ty<'tcx>) {
        let held = self.held(ty);
        self.shared.extend(held.iter().cloned());
    }

    /// Pointers that a signature or a public item fixes.
    fn definition(&mut self, id: LocalDefId) {
        let tcx = self.tcx;
        let did = id.to_def_id();
        let kind = tcx.def_kind(id);
        let reachable = tcx.effective_visibilities(()).is_reachable(id);
        let types: Vec<Ty<'tcx>> = match kind {
            DefKind::Fn | DefKind::AssocFn => tcx
                .fn_sig(did)
                .instantiate_identity()
                .skip_normalization()
                .skip_binder()
                .inputs_and_output
                .to_vec(),
            DefKind::Field | DefKind::TyAlias | DefKind::Static { .. } | DefKind::Const => {
                vec![self.declared(did)]
            }
            DefKind::AssocTy if tcx.trait_impl_of_assoc(did).is_some() => vec![self.declared(did)],
            _ => return,
        };
        if !types.iter().any(|&ty| self.mentions_pointer(ty)) {
            return;
        }
        // `fn run(self: Arc<Self>)`, and what the trait of a library asks for.
        let fixed = tcx.trait_impl_of_assoc(did).is_some_and(|imp| {
            self.origin(tcx.impl_trait_ref(imp).skip_binder().def_id) != Origin::Workspace
        });
        let method = kind == DefKind::AssocFn && tcx.associated_item(did).is_method();
        for (index, ty) in types.into_iter().enumerate() {
            if fixed || method && index == 0 && self.mentions_pointer(ty) && !ty.is_ref() {
                self.share_mentioned(ty);
            }
            if reachable {
                for part in parts(self.tcx, ty) {
                    if let Some(key) = self.key(part) {
                        self.exposed.insert(key);
                    }
                }
            }
        }
    }

    fn share_mentioned(&mut self, ty: Ty<'tcx>) {
        for part in parts(self.tcx, ty) {
            if let Some(key) = self.key(part) {
                self.shared.insert(key);
            }
        }
    }

    /// The pointers that a copy of a `ty` would copy.
    fn held(&mut self, ty: Ty<'tcx>) -> Rc<BTreeSet<String>> {
        if let Some(held) = self.held.get(&ty) {
            return Rc::clone(held);
        }
        let mut found = BTreeSet::new();
        let mut seen = HashSet::new();
        let limit = crate::types::growth_limit(ty);
        let mut stack = vec![ty];
        while let Some(part) = stack.pop() {
            if !seen.insert(part) || crate::types::outgrows(part, limit) {
                continue;
            }
            if pointee(self.tcx, part).is_some() {
                found.extend(self.key(part));
                continue;
            }
            match part.kind() {
                ty::Adt(adt, args) => {
                    stack.extend(args.types());
                    if self.origin(adt.did()) != Origin::Standard && !adt.is_union() {
                        stack.extend(
                            adt.all_fields()
                                .map(|field| field.ty(self.tcx, args).skip_normalization()),
                        );
                    }
                }
                ty::Tuple(elements) => stack.extend(elements.iter()),
                ty::Array(element, _) | ty::Slice(element) => stack.push(element),
                ty::Closure(_, args) => stack.push(args.as_closure().tupled_upvars_ty()),
                ty::Coroutine(_, args) => stack.push(args.as_coroutine().tupled_upvars_ty()),
                _ => {}
            }
        }
        let found = Rc::new(found);
        self.held.insert(ty, Rc::clone(&found));
        found
    }

    /// The name of a pointer type, the same in every crate. The arguments of a workspace type
    /// or trait are left out, so that `Arc<Table<T>>` in generic code speaks for
    /// `Arc<Table<u8>>`, and `Arc<dyn Bus<T>>` for `Arc<dyn Bus<u8>>`.
    fn key(&self, ty: Ty<'tcx>) -> Option<String> {
        let pointee = pointee(self.tcx, ty)?;
        let which = self.pointer_name(ty);
        let pointee = match pointee.kind() {
            ty::Dynamic(object, ..)
                if let Some(principal) = object.principal_def_id()
                    && self.origin(principal) == Origin::Workspace =>
            {
                return Some(with_no_visible_paths!(with_resolve_crate_name!(
                    with_no_trimmed_paths!({
                        let mut traits = vec![self.tcx.def_path_str(principal)];
                        traits.extend(object.auto_traits().map(|auto| self.tcx.def_path_str(auto)));
                        traits[1..].sort_unstable();
                        format!("{which}<dyn {}>", traits.join(" + "))
                    })
                )));
            }
            ty::Adt(adt, _) if self.origin(adt.did()) == Origin::Workspace => self
                .tcx
                .type_of(adt.did())
                .instantiate_identity()
                .skip_normalization(),
            _ if pointee.has_param() || pointee.has_infer() => return None,
            _ => self.tcx.erase_and_anonymize_regions(pointee),
        };
        Some(with_no_visible_paths!(with_resolve_crate_name!(
            with_no_trimmed_paths!(format!("{which}<{pointee}>"))
        )))
    }
}

/// The types that `ty` is made of, with what an `impl Iterator<Item = T>` in it stands for.
fn parts<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Vec<Ty<'tcx>> {
    let mut found = crate::types::parts(ty);
    let mut seen = HashSet::new();
    let mut next = 0;
    while let Some(&part) = found.get(next) {
        next += 1;
        if let ty::Alias(_, alias) = part.kind()
            && let ty::Opaque { def_id } = alias.kind
            && seen.insert(def_id)
        {
            let bounds = tcx
                .explicit_item_bounds(def_id)
                .iter_instantiated_copied(tcx, alias.args)
                .map(ty::Unnormalized::skip_normalization);
            for (bound, _) in bounds {
                match bound.kind().skip_binder() {
                    ty::ClauseKind::Projection(bound) => {
                        found.extend(
                            bound
                                .term
                                .as_type()
                                .into_iter()
                                .flat_map(crate::types::parts),
                        );
                    }
                    ty::ClauseKind::Trait(bound) => {
                        // The first argument is the `impl Trait` itself.
                        let args = bound.trait_ref.args.types().skip(1);
                        found.extend(args.flat_map(crate::types::parts));
                    }
                    _ => {}
                }
            }
        }
    }
    found
}

/// What a reference, or a smart pointer such as `Box`, points to.
fn inside(ty: Ty<'_>) -> Option<Ty<'_>> {
    match ty.kind() {
        ty::Ref(_, inner, _) | ty::RawPtr(inner, _) => Some(inner),
        ty::Adt(_, args) => args.types().next(),
        _ => None,
    }
}

/// `T` of an `Rc<T>` or `Arc<T>`.
fn pointee<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<Ty<'tcx>> {
    match ty.kind() {
        ty::Adt(adt, args)
            if tcx.is_diagnostic_item(sym::Rc, adt.did())
                || tcx.is_diagnostic_item(sym::Arc, adt.did()) =>
        {
            Some(args.type_at(0))
        }
        _ => None,
    }
}
