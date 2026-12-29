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

use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_data_structures::fingerprint::Fingerprint;
use rustc_data_structures::stable_hash::{StableHash, StableHasher};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{CRATE_DEF_ID, LOCAL_CRATE, LocalDefId};
use rustc_hir::{
    BodyId, HirId, ImplItemKind, Item, ItemKind, ItemLocalId, Node, OpaqueTyOrigin, OwnerId,
    OwnerNode, TraitFn, TraitItem, TraitItemKind,
};
use rustc_middle::ich::StableHashState;
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::mir::TerminatorKind;
use rustc_middle::ty::TyCtxt;
use rustc_span::{Span, sym};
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
    let mut hasher = StableHasher::new();
    tcx.with_stable_hashing_context(|mut state| {
        invocation.stable_hash(&mut state, &mut hasher);
        crates(tcx, &mut state, &mut hasher);
        places_in_values(tcx, &mut state, &mut hasher);
        state.while_hashing_spans(false, |state| {
            for owner in tcx.hir_crate_items(()).owners() {
                hash_owner(tcx, owner, state, &mut hasher);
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
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    let private = private_body(tcx, owner);
    if private.is_some() && is_unnamed_outside(tcx, owner) {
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
    attributes.map.stable_hash(state, hasher);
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

/// Whether the function `owner` is private to its crate, so that no path of another crate leads
/// to it. What its types give to the others is in `hidden_type` and `evaluated`. Not said of a
/// method: the driver looks at all the functions of a type of a dependency.
/// Nor of a function with an attribute, which can give it a meaning by itself.
fn is_unnamed_outside(tcx: TyCtxt<'_>, owner: OwnerId) -> bool {
    tcx.def_kind(owner) == DefKind::Fn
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
    if tcx.def_kind(def) != DefKind::OpaqueTy {
        return;
    }
    if let OpaqueTyOrigin::FnReturn { parent, .. } | OpaqueTyOrigin::AsyncFn { parent, .. } =
        tcx.local_opaque_ty_origin(def)
        && matches!(
            tcx.hir_node_by_def_id(parent),
            Node::TraitItem(TraitItem {
                kind: TraitItemKind::Fn(_, TraitFn::Required(..)),
                ..
            })
        )
    {
        return;
    }
    def.stable_hash(state, hasher);
    tcx.type_of(def).stable_hash(state, hasher);
}

/// What rustc infers from a body and writes for other crates when it only checks, by the same
/// choice as `should_encode_mir` of rustc.
fn evaluated(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    state: &mut StableHashState<'_>,
    hasher: &mut StableHasher,
) {
    if is_in_private_body(tcx, def) {
        return;
    }
    if is_coroutine(tcx, def) {
        def.stable_hash(state, hasher);
        tcx.optimized_mir(def).stable_hash(state, hasher);
        tcx.mir_coroutine_witnesses(def).stable_hash(state, hasher);
    } else if is_evaluated(tcx, def) {
        def.stable_hash(state, hasher);
        tcx.mir_for_ctfe(def).stable_hash(state, hasher);
    }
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
/// `Location::caller` does. A function of the standard library that knows its caller only
/// panics with it.
fn places_in_values(tcx: TyCtxt<'_>, state: &mut StableHashState<'_>, hasher: &mut StableHasher) {
    for &def in tcx.mir_keys(()) {
        if !is_evaluated(tcx, def) || is_in_private_body(tcx, def) {
            continue;
        }
        for block in tcx.mir_for_ctfe(def).basic_blocks.iter() {
            let TerminatorKind::Call { func, fn_span, .. } = &block.terminator.kind else {
                continue;
            };
            let Some((callee, _)) = func.const_fn_def() else {
                continue;
            };
            let is_std = matches!(
                tcx.crate_name(callee.krate),
                sym::core | sym::alloc | sym::std
            );
            let tells_place = if is_std {
                tcx.item_name(callee).as_str().contains("caller")
            } else {
                tcx.codegen_fn_attrs(callee)
                    .flags
                    .contains(CodegenFnAttrFlags::TRACK_CALLER)
            };
            if tells_place {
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
}
