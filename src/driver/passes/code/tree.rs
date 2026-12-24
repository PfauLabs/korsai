//! The tree while it is built, and the table of its labels.

use std::collections::{HashMap, HashSet};

use rustc_hir::def_id::{CRATE_DEF_ID, CrateNum, DefId, LOCAL_CRATE, LocalDefId};
use rustc_infer::infer::TyCtxtInferExt as _;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeFoldable, TypeVisitableExt as _};
use rustc_span::{Span, Symbol};
use rustc_trait_selection::infer::InferCtxtExt as _;

use korsai::wire::{CodeKind, CodeNode, RawCodeLabel, StatementAt};

use crate::files::one_based;
use crate::keys::{KeyBuilder, def_token};

pub(super) type LabelId = u32;

/// The first label: "no type".
pub(super) const NO_TYPE: LabelId = 0;

#[derive(Debug, Clone)]
pub(super) struct Tree {
    pub label: LabelId,
    pub ty: LabelId,
    /// The number of the local, for [`CodeKind::Local`] and [`CodeKind::Binding`].
    pub local: Option<u32>,
    pub span: Span,
    pub kids: Vec<Self>,
}

/// A function's tree as the facts hold it.
#[derive(Default)]
pub(super) struct Flat {
    pub nodes: Vec<CodeNode>,
    pub statements: Vec<StatementAt>,
}

impl Tree {
    pub fn new(label: LabelId, ty: LabelId, span: Span, kids: Vec<Self>) -> Self {
        Self {
            label,
            ty,
            local: None,
            span: span.source_callsite(),
            kids,
        }
    }

    /// Writes the tree with each node before its children, and where the statements are.
    pub fn flatten(&self, labels: &Labels<'_>, out: &mut Flat) {
        let at = out.nodes.len();
        let source_map = labels.tcx.sess.source_map();
        let start = source_map.lookup_char_pos(self.span.lo());
        out.nodes.push(CodeNode {
            label: self.label,
            ty: self.ty,
            below: self.local.unwrap_or(0),
            line: one_based(start.line),
        });
        let is_block = labels.kind(self.label) == CodeKind::Block;
        for kid in &self.kids {
            if is_block {
                let first = source_map.lookup_char_pos(kid.span.lo());
                let end = source_map.lookup_char_pos(kid.span.hi());
                out.statements.push(StatementAt(
                    u32::try_from(out.nodes.len()).unwrap_or(u32::MAX),
                    one_based(first.col.0 + 1),
                    one_based(end.line),
                    one_based(end.col.0 + 1),
                ));
            }
            kid.flatten(labels, out);
        }
        let below = u32::try_from(out.nodes.len() - at - 1).unwrap_or(u32::MAX);
        if self.local.is_none()
            && let Some(node) = out.nodes.get_mut(at)
        {
            node.below = below;
        }
    }
}

pub(super) struct Labels<'tcx> {
    tcx: TyCtxt<'tcx>,
    /// The libraries of the workspace that this crate knows, and this crate.
    workspace: Vec<CrateNum>,
    /// What stands for the crate in the paths of its own items: its name, or `app::bin:tool` for
    /// a target of the package `app` beside the library. Two targets can have the same name.
    krate: String,
    ids: HashMap<(CodeKind, String), LabelId>,
    list: Vec<RawCodeLabel>,
    /// The function that the types are of.
    owner: LocalDefId,
    types: HashMap<(Ty<'tcx>, Option<LocalDefId>), LabelId>,
    /// The types whose values do more than free memory when they are dropped.
    dropped: HashSet<(LabelId, Option<LocalDefId>)>,
    tokens: HashMap<DefId, String>,
}

impl<'tcx> Labels<'tcx> {
    pub fn new(tcx: TyCtxt<'tcx>, keys: &KeyBuilder<'_, 'tcx>) -> Self {
        let mut labels = Self {
            tcx,
            workspace: std::iter::once(LOCAL_CRATE)
                .chain(tcx.crates(()).iter().copied())
                .filter(|krate| keys.is_workspace_def(krate.as_def_id()))
                .collect(),
            krate: keys
                .target_path()
                .unwrap_or_else(|| tcx.crate_name(LOCAL_CRATE).to_string()),
            ids: HashMap::new(),
            list: Vec::new(),
            owner: CRATE_DEF_ID,
            types: HashMap::new(),
            dropped: HashSet::new(),
            tokens: HashMap::new(),
        };
        labels.id(CodeKind::Type, "");
        labels
    }

    /// The types from here on are those in `owner`.
    pub const fn enter(&mut self, owner: LocalDefId) {
        self.owner = owner;
    }

    pub fn finish(self) -> Vec<RawCodeLabel> {
        self.list
    }

    pub fn id(&mut self, kind: CodeKind, text: &str) -> LabelId {
        if let Some(&id) = self.ids.get(&(kind, text.to_owned())) {
            return id;
        }
        let id = LabelId::try_from(self.list.len()).unwrap_or(LabelId::MAX);
        self.ids.insert((kind, text.to_owned()), id);
        self.list.push(RawCodeLabel(kind, text.to_owned()));
        id
    }

    pub fn kind(&self, id: LabelId) -> CodeKind {
        self.get(id).map_or(CodeKind::Other, |label| label.0)
    }

    pub fn text(&self, id: LabelId) -> &str {
        self.get(id).map_or("", |label| label.1.as_str())
    }

    fn get(&self, id: LabelId) -> Option<&RawCodeLabel> {
        self.list.get(id as usize)
    }

    pub fn token(&mut self, did: DefId) -> &str {
        self.tokens.entry(did).or_insert_with(|| {
            let token = def_token(self.tcx, did);
            match token.split_once("::") {
                Some((_, path)) if did.is_local() => format!("{}::{path}", self.krate),
                _ => token,
            }
        })
    }

    /// Whether dropping a value of the type `id` does more than free memory.
    pub fn is_dropped(&self, id: LabelId) -> bool {
        [None, Some(self.owner)]
            .into_iter()
            .any(|owner| self.dropped.contains(&(id, owner)))
    }

    pub fn ty(&mut self, ty: Ty<'tcx>) -> LabelId {
        // What a generic parameter can do depends on the function.
        let owner = ty.has_param().then_some(self.owner);
        if let Some(&id) = self.types.get(&(ty, owner)) {
            return id;
        }
        let text = self.ty_text(ty);
        let id = self.id(CodeKind::Type, &text);
        self.types.insert((ty, owner), id);
        // All closures have one text, whatever they hold.
        if !text.contains("{closure") && self.drops(ty) {
            self.dropped.insert((id, owner));
        }
        id
    }

    pub fn ty_text(&mut self, ty: Ty<'tcx>) -> String {
        let mut text = String::new();
        self.write_ty(ty, &mut text, 0);
        text
    }

    pub fn const_text(&self, constant: ty::Const<'tcx>) -> String {
        by_index(self.tcx, constant).to_string()
    }

    /// Whether dropping the value is more than freeing memory. A value that can be cloned is data,
    /// not a guard or a handle, unless the workspace itself wrote a `Drop` for it.
    fn drops(&self, ty: Ty<'tcx>) -> bool {
        // The type may be from inside a `for<'a>`.
        let ty = ty::fold_regions(self.tcx, ty, |_, _| self.tcx.lifetimes.re_erased);
        let env = ty::TypingEnv::non_body_analysis(self.tcx, self.owner);
        let clone = self.tcx.lang_items().clone_trait();
        !ty.has_escaping_bound_vars()
            && ty.has_significant_drop(self.tcx, env)
            && (self.has_own_drop(ty)
                || !clone.is_some_and(|clone| {
                    let (infcx, param_env) = self.tcx.infer_ctxt().build_with_typing_env(env);
                    infcx
                        .type_implements_trait(clone, [ty], param_env)
                        .must_apply_modulo_regions()
                }))
    }

    /// Whether the workspace wrote the `Drop` of the type or of a part of it.
    fn has_own_drop(&self, ty: Ty<'tcx>) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![ty];
        while let Some(ty) = stack.pop() {
            let parts = ty.walk().filter_map(|part| part.as_type()?.ty_adt_def());
            for adt in parts.filter(|adt| self.workspace.contains(&adt.did().krate)) {
                if adt.destructor(self.tcx).is_some() {
                    return true;
                }
                if seen.insert(adt.did()) {
                    stack.extend(adt.all_fields().map(|field| {
                        self.tcx
                            .type_of(field.did)
                            .instantiate_identity()
                            .skip_normalization()
                    }));
                }
            }
        }
        false
    }

    /// A bound of a generic parameter: what has to hold for the caller's type. None for one that
    /// only relates lifetimes.
    pub fn bound(&mut self, clause: ty::Clause<'tcx>) -> Option<LabelId> {
        let mut text = String::from("bound ");
        match clause.kind().skip_binder() {
            ty::ClauseKind::Trait(bound) => {
                text.push_str(self.token(bound.def_id()));
                self.write_args(bound.trait_ref.args, &mut text, 0);
            }
            ty::ClauseKind::Projection(bound) => {
                text.push_str(self.token(bound.projection_term.expect_projection_def_id()));
                self.write_args(bound.projection_term.args, &mut text, 0);
                text.push_str(" = ");
                if let Some(ty) = bound.term.as_type() {
                    self.write_ty(ty, &mut text, 0);
                }
            }
            ty::ClauseKind::TypeOutlives(bound) if bound.1.is_static() => {
                text.push_str("'static ");
                self.write_ty(bound.0, &mut text, 0);
            }
            _ => return None,
        }
        Some(self.id(CodeKind::Context, &text))
    }

    /// The type with `'` for all its lifetimes, with generic parameters by index and every
    /// closure alike.
    fn write_ty(&mut self, ty: Ty<'tcx>, out: &mut String, depth: usize) {
        const MAX_DEPTH: usize = 12;
        if depth > MAX_DEPTH {
            out.push_str("..");
            return;
        }
        match ty.kind() {
            ty::Adt(adt, args) => {
                out.push_str(self.token(adt.did()));
                self.write_args(args, out, depth);
            }
            ty::Ref(_, inner, mutability) => {
                out.push_str(if mutability.is_mut() { "&mut " } else { "&" });
                self.write_ty(inner, out, depth + 1);
            }
            ty::Slice(inner) => {
                out.push('[');
                self.write_ty(inner, out, depth + 1);
                out.push(']');
            }
            ty::Array(inner, len) => {
                out.push('[');
                self.write_ty(inner, out, depth + 1);
                out.push_str("; ");
                out.push_str(&self.const_text(len));
                out.push(']');
            }
            ty::Tuple(parts) => {
                out.push('(');
                for part in parts {
                    self.write_ty(part, out, depth + 1);
                    out.push(',');
                }
                out.push(')');
            }
            ty::Param(param) => {
                out.push('$');
                out.push_str(&param.index.to_string());
            }
            ty::FnDef(..)
            | ty::Closure(..)
            | ty::CoroutineClosure(..)
            | ty::Coroutine(..)
            | ty::CoroutineWitness(..) => out.push_str("{closure}"),
            _ => {
                let text = ty::print::with_crate_prefix!(ty::print::with_no_trimmed_paths!(
                    self.tcx
                        .erase_and_anonymize_regions(by_index(self.tcx, ty))
                        .to_string()
                ));
                let mut parts = text.split("crate::");
                out.push_str(parts.next().unwrap_or_default());
                for part in parts {
                    // Another crate can be called `my_crate`.
                    let goes_on = out.ends_with(|char: char| char == '_' || char.is_alphanumeric());
                    out.push_str(if goes_on { "crate" } else { &self.krate });
                    out.push_str("::");
                    out.push_str(part);
                }
            }
        }
    }

    fn write_args(&mut self, args: ty::GenericArgs<'tcx>, out: &mut String, depth: usize) {
        let mut open = args.iter().any(|arg| arg.as_region().is_some());
        if open {
            out.push_str("<'");
        }
        for arg in args {
            if arg.as_region().is_some() {
                continue;
            }
            out.push_str(if open { ", " } else { "<" });
            open = true;
            if let Some(part) = arg.as_type() {
                self.write_ty(part, out, depth + 1);
            } else if let Some(constant) = arg.as_const() {
                out.push_str(&self.const_text(constant));
            }
        }
        if open {
            out.push('>');
        }
    }
}

/// `value` with `$0`, `$1` and so on for the names of generic parameters.
fn by_index<'tcx, T: TypeFoldable<TyCtxt<'tcx>>>(tcx: TyCtxt<'tcx>, value: T) -> T {
    let name = |index: u32| Symbol::intern(&format!("${index}"));
    value.fold_with(&mut ty::BottomUpFolder {
        tcx,
        ty_op: |ty: Ty<'tcx>| match ty.kind() {
            ty::Param(param) => Ty::new_param(tcx, param.index, name(param.index)),
            _ => ty,
        },
        lt_op: |lifetime| lifetime,
        ct_op: |constant: ty::Const<'tcx>| match constant.kind() {
            ty::ConstKind::Param(param) => {
                let param = ty::ParamConst::new(param.index, name(param.index));
                ty::Const::new_param(tcx, param)
            }
            _ => constant,
        },
    })
}
