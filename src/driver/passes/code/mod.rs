//! The code of each production function as a tree of nodes ([`RawCode`]), for the rules that
//! compare functions. The tree is the HIR with names resolved, and with the ways to write one
//! thing brought to one form (`normalize`), so that equal trees mean equal code.

mod build;
mod gates;
mod items;
mod lifetimes;
mod normalize;
mod tree;

use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_hir as hir;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::LocalDefId;
use rustc_middle::ty::elaborate::elaborate;
use rustc_middle::ty::{TyCtxt, Unnormalized};
use rustc_span::Span;

use korsai::wire::{CodeFlags, CodeKind, PackedNodes, RawCode, RawCodeLabel};

use crate::hir_util;
use crate::keys::KeyBuilder;
use build::Builder;
use tree::{Flat, Labels};

pub fn collect<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
) -> (Vec<RawCodeLabel>, Vec<RawCode>) {
    let mut labels = Labels::new(tcx, keys);
    let mut codes = Vec::new();
    for owner in tcx.hir_body_owners() {
        if !matches!(tcx.def_kind(owner), DefKind::Fn | DefKind::AssocFn)
            || !tcx.has_typeck_results(owner)
            || tcx.def_span(owner).from_expansion()
            || tcx.def_ident_span(owner).is_some_and(Span::from_expansion)
            || hir_util::respanned_item(tcx, owner)
        {
            continue;
        }
        let Some(item) = keys.key_for_def(owner.to_def_id()) else {
            continue;
        };
        let (tree, is_async) = Builder::new(tcx, owner, &mut labels).function();
        let mut flat = Flat::default();
        tree.flatten(&labels, &mut flat);
        let (mut flags, mut context) = surroundings(tcx, keys, owner, &mut labels);
        // Code that another `cfg` would switch on is not in the tree.
        let span = tcx.hir_body_owned_by(owner).value.span;
        if let Some(hash) = gates::hash(tcx, &labels, &tree, span) {
            context.push(labels.id(CodeKind::Context, &format!("cfg inside #{hash:x}")));
        }
        flags.set(CodeFlags::ASYNC, is_async);
        let token = labels.token(owner.to_def_id()).to_owned();
        codes.push(RawCode {
            item,
            flags,
            token: labels.id(CodeKind::Call, &token),
            context,
            nodes: PackedNodes(flat.nodes),
            statements: flat.statements,
        });
    }
    (labels.finish(), codes)
}

/// The flags of `owner`, and the labels of what it is under.
fn surroundings<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    owner: LocalDefId,
    labels: &mut Labels<'tcx>,
) -> (CodeFlags, Vec<u32>) {
    let mut flags = CodeFlags::EMPTY;
    let mut context = Vec::new();
    for (depth, local) in
        std::iter::successors(Some(owner), |&local| tcx.opt_local_parent(local)).enumerate()
    {
        for attr in tcx.hir_attrs(tcx.local_def_id_to_hir_id(local)) {
            match attr {
                Attribute::Parsed(AttributeKind::CfgTrace(entries)) => {
                    context.extend(
                        entries.iter().map(|(entry, _)| {
                            labels.id(CodeKind::Context, &format!("cfg({entry})"))
                        }),
                    );
                }
                Attribute::Parsed(AttributeKind::Deprecated { .. }) => {
                    flags.set(CodeFlags::DEPRECATED, true);
                }
                Attribute::Parsed(AttributeKind::TargetFeature { .. }) if depth == 0 => {
                    flags.set(CodeFlags::TARGET_FEATURE, true);
                }
                Attribute::Parsed(AttributeKind::TrackCaller(..)) if depth == 0 => {
                    flags.set(CodeFlags::TRACK_CALLER, true);
                }
                _ => {}
            }
        }
    }
    let bounds = tcx.clauses_of(owner).instantiate_identity(tcx).clauses;
    // `T: Eq` promises `T: PartialEq` too.
    let bounds = elaborate(
        tcx,
        bounds.into_iter().map(Unnormalized::skip_normalization),
    );
    context.extend(bounds.into_iter().filter_map(|bound| labels.bound(bound)));
    context.sort_unstable();
    context.dedup();
    let sig = tcx.fn_sig(owner).skip_binder();
    flags.set(CodeFlags::UNSAFE, sig.safety().is_unsafe());
    flags.set(CodeFlags::CONST, tcx.is_const_fn(owner.to_def_id()));
    if let Some(parent) = tcx.opt_local_parent(owner)
        && matches!(tcx.def_kind(parent), DefKind::Impl { of_trait: true })
        && let Some(implemented) = tcx.impl_opt_trait_ref(parent.to_def_id())
    {
        let implemented = implemented
            .instantiate_identity()
            .skip_normalization()
            .def_id;
        flags.set(CodeFlags::TRAIT_IMPL, true);
        flags.set(
            CodeFlags::FOREIGN_TRAIT,
            !keys.is_workspace_def(implemented),
        );
        let implemented = labels.token(implemented).to_owned();
        context.push(labels.id(CodeKind::Context, &implemented));
    }
    (flags, context)
}

/// Whether `span` is code that a macro wrote; what the compiler desugars does not count.
fn from_macro(span: Span) -> bool {
    span.from_expansion() && hir_util::is_macro_expansion(span)
}

type Hir<'tcx> = &'tcx hir::Expr<'tcx>;
