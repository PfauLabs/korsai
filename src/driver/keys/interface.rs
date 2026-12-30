//! What the crates that depend on this one can see of it, as one hash.
//!
//! rustc gives a crate new metadata after every edit, since the metadata holds the position of
//! each item and a hash of the whole HIR. A dependent sees neither the body of a plain function
//! nor the place of an item, so while this hash stays the same, the metadata of an earlier
//! compilation still describes the crate (see `units`).
//!
//! What a dependent sees of a body is what rustc infers from it, and an edit in one function can
//! change what it infers for another one. So beside the HIR, the hash has the results that rustc
//! writes into the metadata: the hidden type of each opaque type, what each coroutine holds and
//! the MIR that is evaluated at compile time. `docs/build-cache.md` lists each way.

use std::collections::HashSet;

use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_data_structures::fingerprint::Fingerprint;
use rustc_data_structures::stable_hash::{StableHash, StableHasher};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{CRATE_DEF_ID, CrateNum, DefId, LOCAL_CRATE, LocalDefId};
use rustc_hir::{
    BodyId, HirId, ImplItemKind, Item, ItemKind, ItemLocalId, Node, OpaqueTyOrigin, OwnerId,
    OwnerNode, TraitFn, TraitItem, TraitItemKind,
};
use rustc_middle::ich::StableHashState;
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::mir::{Body, TerminatorKind};
use rustc_middle::ty::{
    self, Ty, TyCtxt, TypeSuperVisitable as _, TypeVisitable as _, TypeVisitor,
};
use rustc_span::Span;
use rustc_structures::CrateType;

/// `None` when no crate depends on the metadata of this unit: a binary, a test, a proc macro.
pub fn hash(tcx: TyCtxt<'_>, invocation: u64) -> Option<String> {
    if tcx.sess.opts.test
        || !tcx.crate_types().contains(&CrateType::Rlib)
        || tcx.sess.opts.unstable_opts.always_encode_mir
        || tcx.sess.opts.output_types.should_codegen()
    {
        return None;
    }
    let named = named_by_inference(tcx);
    let mut hasher = StableHasher::new();
    tcx.with_stable_hashing_context(|mut state| {
        invocation.stable_hash(&mut state, &mut hasher);
        crates(tcx, &mut state, &mut hasher);
        places_in_values(tcx, &mut state, &mut hasher);
        state.while_hashing_spans(false, |state| {
            for owner in tcx.hir_crate_items(()).owners() {
                hash_owner(tcx, owner, &named, state, &mut hasher);
            }
            for def in tcx.iter_local_def_id() {
                expansion(tcx, def, state, &mut hasher);
                visibility(tcx, def, state, &mut hasher);
                hidden_type(tcx, def, state, &mut hasher);
            }
            for &def in tcx.mir_keys(()) {
                evaluated(tcx, def, state, &mut hasher);
            }
        });
        for owner in tcx.hir_crate_items(()).owners() {
            if matches!(tcx.def_kind(owner), DefKind::Macro(_)) {
                macro_text(tcx, owner, &mut state, &mut hasher);
            }
        }
    });
    let hash: Fingerprint = hasher.finish();
    Some(hash.to_hex())
}

/// Every crate that this one loads: a dependency whose interface changed changes what its types,
/// traits and re-exports mean here.
fn crates(tcx: TyCtxt<'_>, state: &mut StableHashState<'_>, hasher: &mut StableHasher) {
    tcx.stable_crate_id(LOCAL_CRATE).stable_hash(state, hasher);
    for &krate in tcx.crates(()) {
        tcx.stable_crate_id(krate).stable_hash(state, hasher);
        tcx.crate_hash(krate).stable_hash(state, hasher);
        format!("{:?}", tcx.crate_dep_kind(krate)).stable_hash(state, hasher);
    }
}

fn hash_owner(
    tcx: TyCtxt<'_>,
    owner: OwnerId,
    named: &HashSet<LocalDefId>,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    let private = private_body(tcx, owner);
    if private.is_some() && is_unnamed_outside(tcx, owner, named) {
        return;
    }
    let nodes = tcx.hir_owner_nodes(owner);
    owner.def_id.stable_hash(state, hasher);
    match nodes.node() {
        // Each item is hashed with its path, and the list has the items that no one sees too.
        OwnerNode::Crate(_) => {}
        OwnerNode::Item(&Item {
            kind: ItemKind::Mod(name, _),
            ..
        }) => name.stable_hash(state, hasher),
        node if private.is_some() => without_body(node, owner).stable_hash(state, hasher),
        node => node.stable_hash(state, hasher),
    }
    let attributes = tcx.hir_attr_map(owner);
    for &(id, attributes) in attributes.map.iter() {
        // `matches!` alone puts one into a body.
        if private.is_none_or(|body| id != body.local_id && !is_within(tcx, owner, id, body)) {
            id.stable_hash(state, hasher);
            attributes.stable_hash(state, hasher);
        }
    }
    attributes.define_opaque.stable_hash(state, hasher);
    for &(id, body) in nodes.bodies.iter() {
        match private {
            // Other crates see the names of the parameters.
            Some(private) if id == private.local_id => body.params.stable_hash(state, hasher),
            Some(private) if is_within(tcx, owner, id, private) => {}
            _ => {
                id.stable_hash(state, hasher);
                body.stable_hash(state, hasher);
            }
        }
    }
}

/// The body of the function `owner` when no other crate can see any of it: not evaluated at
/// compile time, and with no opaque type, whose hidden type, auto traits and coroutine layout
/// come from the body.
fn private_body(tcx: TyCtxt<'_>, owner: OwnerId) -> Option<HirId> {
    let function = owner.def_id;
    if !matches!(tcx.def_kind(function), DefKind::Fn | DefKind::AssocFn)
        || tcx.is_const_fn(function)
        || tcx.is_conditionally_const(function)
        || tcx.asyncness(function).is_async()
        || !tcx.opaque_types_defined_by(function).is_empty()
    {
        return None;
    }
    let BodyId { hir_id } = tcx.hir_node_by_def_id(function).body_id()?;
    Some(hir_id)
}

/// Whether nothing that another crate sees leads to the function `owner`: it is private to its
/// crate, and no type that rustc inferred for the others is in `named`. Not said of a method: the driver looks at all the functions of a type of a dependency.
/// Nor of a function with an attribute, which can give it a meaning by itself.
fn is_unnamed_outside(tcx: TyCtxt<'_>, owner: OwnerId, named: &HashSet<LocalDefId>) -> bool {
    tcx.def_kind(owner) == DefKind::Fn
        && !named.contains(&owner.def_id)
        && !tcx.local_visibility(owner.def_id).is_public()
        && tcx
            .hir_attrs(HirId::make_owner(owner.def_id))
            .iter()
            .all(|attribute| {
                matches!(
                    attribute,
                    Attribute::Parsed(AttributeKind::DocComment { .. })
                )
            })
}

/// The function with a fixed id for its body: the real one counts the nodes of the body.
fn without_body(node: OwnerNode<'_>, owner: OwnerId) -> impl StableHash {
    let body = BodyId {
        hir_id: HirId::make_owner(owner.def_id),
    };
    let mut parts = (None, None, None);
    match node {
        OwnerNode::Item(&(mut item)) => {
            if let ItemKind::Fn { body: id, .. } = &mut item.kind {
                *id = body;
            }
            parts.0 = Some(item);
        }
        OwnerNode::ImplItem(&(mut item)) => {
            if let ImplItemKind::Fn(_, id) = &mut item.kind {
                *id = body;
            }
            parts.1 = Some(item);
        }
        OwnerNode::TraitItem(&(mut item)) => {
            if let TraitItemKind::Fn(_, TraitFn::Provided(id)) = &mut item.kind {
                *id = body;
            }
            parts.2 = Some(item);
        }
        _ => {}
    }
    parts
}

/// Whether the body at `id` is written inside `outer`, as that of a closure is. The
/// length of an array in the signature is a body of the same owner, but outside.
fn is_within(tcx: TyCtxt<'_>, owner: OwnerId, id: ItemLocalId, outer: HirId) -> bool {
    let id = HirId {
        owner,
        local_id: id,
    };
    tcx.hir_parent_id_iter(id).any(|parent| parent == outer)
}

/// The type behind an `impl Trait`: other crates see whether it is `Send`, and its size.
fn hidden_type(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    if has_hidden_type(tcx, def) {
        def.stable_hash(state, hasher);
        tcx.type_of(def).stable_hash(state, hasher);
    }
}

/// Not the `impl Trait` of a trait method without a body.
fn has_hidden_type(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    if tcx.def_kind(def) != DefKind::OpaqueTy {
        return false;
    }
    let is_required = if let OpaqueTyOrigin::FnReturn { parent, .. }
    | OpaqueTyOrigin::AsyncFn { parent, .. } = tcx.local_opaque_ty_origin(def)
    {
        matches!(
            tcx.hir_node_by_def_id(parent),
            Node::TraitItem(TraitItem {
                kind: TraitItemKind::Fn(_, TraitFn::Required(..)),
                ..
            })
        )
    } else {
        false
    };
    !is_required
}

/// The items that the types which rustc inferred for other crates name. A function is a type of
/// its own, and `Iterator::map(f)` or `F::Output` gives a dependent what is in its signature.
/// The signature names types only as the HIR does, and the hash has the HIR of all the types.
fn named_by_inference(tcx: TyCtxt<'_>) -> HashSet<LocalDefId> {
    let mut named = Named {
        tcx,
        found: HashSet::new(),
    };
    for def in tcx.iter_local_def_id() {
        if has_hidden_type(tcx, def) {
            tcx.type_of(def).skip_binder().visit_with(&mut named);
        }
    }
    for &def in tcx.mir_keys(()) {
        for body in inferred_bodies(tcx, def) {
            body.visit_with(&mut named);
        }
    }
    named.found
}

struct Named<'tcx> {
    tcx: TyCtxt<'tcx>,
    found: HashSet<LocalDefId>,
}

impl Named<'_> {
    /// The generics and the bounds of a closure are those of the function around it.
    fn add(&mut self, def: DefId) {
        let mut next = Some(def);
        while let Some(def) = next {
            if let Some(local) = def.as_local() {
                self.found.insert(local);
            }
            next = self.tcx.generics_of(def).parent;
        }
    }
}

impl<'tcx> TypeVisitor<TyCtxt<'tcx>> for Named<'tcx> {
    fn visit_ty(&mut self, ty: Ty<'tcx>) {
        if let ty::FnDef(def, _)
        | ty::Closure(def, _)
        | ty::CoroutineClosure(def, _)
        | ty::Coroutine(def, _)
        | ty::CoroutineWitness(def, _) = ty.kind()
        {
            self.add(def);
        }
        ty.super_visit_with(self);
    }
}

/// The MIR of `def` that rustc writes for other crates when it only checks, by the same choice as
/// `should_encode_mir` of rustc.
fn inferred_bodies(tcx: TyCtxt<'_>, def: LocalDefId) -> Vec<&Body<'_>> {
    if is_in_private_body(tcx, def) {
        return Vec::new();
    }
    let body = if is_coroutine(tcx, def) {
        tcx.optimized_mir(def)
    } else if is_evaluated(tcx, def) {
        tcx.mir_for_ctfe(def)
    } else {
        return Vec::new();
    };
    std::iter::once(body).chain(tcx.promoted_mir(def)).collect()
}

/// What rustc infers from a body and writes for other crates.
fn evaluated(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    let bodies = inferred_bodies(tcx, def);
    if bodies.is_empty() {
        return;
    }
    def.stable_hash(state, hasher);
    bodies.stable_hash(state, hasher);
}

fn is_coroutine(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    match tcx.def_kind(def) {
        DefKind::Closure => tcx.is_coroutine(def.to_def_id()),
        DefKind::SyntheticCoroutineBody => true,
        _ => false,
    }
}

fn is_evaluated(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    match tcx.def_kind(def) {
        DefKind::AnonConst
        | DefKind::AssocConst
        | DefKind::Const
        | DefKind::Static { nested: false, .. } => true,
        DefKind::Fn | DefKind::AssocFn | DefKind::Closure => tcx.is_const_fn(def),
        _ => false,
    }
}

/// Whether `def` is a closure or a constant that is written inside the body of a plain function.
fn is_in_private_body(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    if def == CRATE_DEF_ID {
        return false;
    }
    let id = tcx.local_def_id_to_hir_id(def);
    private_body(tcx, id.owner)
        .is_some_and(|body| tcx.hir_parent_id_iter(id).any(|parent| parent == body))
}

/// The place of each call at compile time that can put its own place into a value, as
/// `Location::caller` does.
fn places_in_values(tcx: TyCtxt<'_>, state: &mut StableHashState<'_>, hasher: &mut StableHasher) {
    for &def in tcx.mir_keys(()) {
        if !is_evaluated(tcx, def) {
            continue;
        }
        for block in inferred_bodies(tcx, def)
            .iter()
            .flat_map(|body| body.basic_blocks.iter())
        {
            let TerminatorKind::Call { func, fn_span, .. } = &block.terminator.kind else {
                continue;
            };
            let callee = func.const_fn_def().map(|(callee, _)| callee);
            if callee.is_some_and(|callee| !tells_place(tcx, callee)) {
                continue;
            }
            let source_map = tcx.sess.source_map();
            for span in [fn_span, &fn_span.source_callsite()] {
                let start = source_map.lookup_char_pos(span.lo());
                start.file.name.stable_hash(state, hasher);
                start.line.stable_hash(state, hasher);
                start.col.0.stable_hash(state, hasher);
            }
        }
    }
}

/// Whether a call of `callee` can give its place to the callee. A function of the standard library
/// that knows its caller only panics with it. The `impl` that a trait method leads to can have
/// the attribute when the trait does not.
fn tells_place(tcx: TyCtxt<'_>, callee: DefId) -> bool {
    if tcx.trait_of_assoc(callee).is_some() {
        return true;
    }
    if is_from_sysroot(tcx, callee.krate) {
        tcx.item_name(callee).as_str().contains("caller")
    } else {
        tcx.codegen_fn_attrs(callee)
            .flags
            .contains(CodegenFnAttrFlags::TRACK_CALLER)
            || ends_in_tail_call(tcx, callee)
    }
}

/// Whether `krate` comes with the compiler. Its name does not tell: any package can have the name
/// `core`.
fn is_from_sysroot(tcx: TyCtxt<'_>, krate: CrateNum) -> bool {
    let sysroot = tcx.sess.opts.sysroot.path();
    krate != LOCAL_CRATE
        && tcx
            .used_crate_source(krate)
            .paths()
            .all(|path| path.starts_with(sysroot))
}

/// Whether `callee` can hand over to another function with `become`. That one then has the place of
/// the call of `callee` for its own.
fn ends_in_tail_call(tcx: TyCtxt<'_>, callee: DefId) -> bool {
    matches!(tcx.def_kind(callee), DefKind::Fn | DefKind::AssocFn)
        && tcx.is_const_fn(callee)
        && tcx.intrinsic(callee).is_none()
        && tcx
            .mir_for_ctfe(callee)
            .basic_blocks
            .iter()
            .any(|block| matches!(block.terminator.kind, TerminatorKind::TailCall { .. }))
}

/// Who can name an item, which the HIR has only as the position of the `pub`, and what each
/// module offers to other crates, with its re-exports.
fn visibility(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    let kind = tcx.def_kind(def);
    let is_named = matches!(
        kind,
        DefKind::Mod
            | DefKind::Struct
            | DefKind::Union
            | DefKind::Enum
            | DefKind::Variant
            | DefKind::Trait
            | DefKind::TyAlias
            | DefKind::ForeignTy
            | DefKind::TraitAlias
            | DefKind::AssocTy
            | DefKind::Fn
            | DefKind::Const
            | DefKind::Static { nested: false, .. }
            | DefKind::Ctor(..)
            | DefKind::AssocFn
            | DefKind::AssocConst
            | DefKind::Macro(..)
            | DefKind::Field
    );
    if is_named && tcx.local_visibility(def).is_public() {
        tcx.def_path_hash(def.to_def_id())
            .stable_hash(state, hasher);
    }
    if matches!(kind, DefKind::Mod | DefKind::Enum | DefKind::Trait) {
        for child in tcx.module_children_local(def) {
            if child.vis.is_public() {
                def.stable_hash(state, hasher);
                child.stable_hash(state, hasher);
            }
        }
    }
}

/// Whether an item is written by hand, by a derive or by another macro: the HIR tells it only in
/// its spans.
fn expansion(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    if matches!(
        tcx.def_kind(def),
        DefKind::Closure
            | DefKind::AnonConst
            | DefKind::SyntheticCoroutineBody
            | DefKind::TestBinderConstraints
    ) {
        return;
    }
    let span = tcx.def_span(def);
    if span.from_expansion() {
        tcx.def_path_hash(def.to_def_id())
            .stable_hash(state, hasher);
        span.ctxt()
            .outer_expn_data()
            .kind
            .stable_hash(state, hasher);
    }
}

/// The text of a macro and where it is: code that a dependent expands keeps its position in the
/// body of the macro, and the facts of the dependent name that position.
fn macro_text(
    tcx: TyCtxt<'_>,
    owner: OwnerId,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    let source_map = tcx.sess.source_map();
    let mut place = |span: Span| {
        let start = source_map.lookup_char_pos(span.lo());
        start.file.name.stable_hash(state, hasher);
        start.line.stable_hash(state, hasher);
        start.col.0.stable_hash(state, hasher);
        source_map
            .span_to_snippet(span)
            .ok()
            .stable_hash(state, hasher);
    };
    let span = tcx.hir_span_with_body(HirId::make_owner(owner.def_id));
    place(span);
    place(tcx.def_span(owner));
    if span.from_expansion() {
        // The tokens of a macro that a macro wrote can come from anywhere in the call.
        place(span.source_callsite());
    }
    if tcx.local_visibility(owner.def_id).is_public() {
        files_of_macro(tcx, span, state, hasher);
    }
}

/// The whole text of each file that the code of a macro comes from. The driver reads the code that a
/// dependent expands from these files, and rustc does not give it the text of a file that is not
/// the one that the metadata was made from.
fn files_of_macro(
    tcx: TyCtxt<'_>,
    span: Span,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    let source_map = tcx.sess.source_map();
    let mut at = span;
    loop {
        let file = source_map.lookup_source_file(at.lo());
        file.name.stable_hash(state, hasher);
        file.src_hash.stable_hash(state, hasher);
        if !at.from_expansion() {
            return;
        }
        let expansion = at.ctxt().outer_expn_data();
        let definition = source_map.lookup_source_file(expansion.def_site.lo());
        definition.name.stable_hash(state, hasher);
        definition.src_hash.stable_hash(state, hasher);
        at = expansion.call_site;
    }
}
