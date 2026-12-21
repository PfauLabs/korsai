//! `held-across-await` facts: non-suspendable guards (`tracing::span::Entered` /
//! `EnteredSpan`, sync lock guards, `RefCell` borrows, and modeled guard types) kept alive
//! across `.await` suspension points in production async code, extracted from rustc's MIR
//! `CoroutineLayout`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::{CoroutineDesugaring, CoroutineKind};
use rustc_middle::ty::{self, Ty, TyCtxt};

use korsai::models::schema::ActiveModels;
use korsai::wire::{RawAwaitSite, RawHeldAcrossAwait};

use crate::files::{FilePathCache, span_end};
use crate::hir_util;
use crate::keys::KeyBuilder;
use crate::paths;

/// Built-in `std` and `core` guard types that must not stay alive across `.await`.
const STD_GUARDS: [&str; 8] = [
    "std::sync::MutexGuard",
    "std::sync::MappedMutexGuard",
    "std::sync::RwLockReadGuard",
    "std::sync::RwLockWriteGuard",
    "std::sync::MappedRwLockReadGuard",
    "std::sync::MappedRwLockWriteGuard",
    "core::cell::Ref",
    "core::cell::RefMut",
];

/// Owning standard collection wrappers whose type argument holds owned elements.
const OWNING_COLLECTIONS: [&str; 6] = [
    "alloc::vec::Vec",
    "alloc::collections::VecDeque",
    "alloc::collections::LinkedList",
    "alloc::collections::BTreeMap",
    "std::collections::HashMap",
    "smallvec::SmallVec",
];

/// Number of non-suspend variants in rustc's `CoroutineLayout`:
/// `0 = Unresumed`, `1 = Returned`, `2 = Panicked`. Variant indices `>= 3` are suspend points.
const RESERVED_COROUTINE_VARIANTS: usize = 3;

const MAX_TYPE_DEPTH: usize = 8;

pub fn collect<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    models: &ActiveModels,
    paths: &FilePathCache,
) -> Vec<RawHeldAcrossAwait> {
    if tcx.dcx().has_errors().is_some() {
        return Vec::new();
    }
    let mut grouped: BTreeMap<GroupKey, GroupValue> = BTreeMap::new();
    let finder = GuardFinder::new(tcx, models);
    let mut root_may_hold_guard: HashMap<LocalDefId, bool> = HashMap::new();

    for &local_def_id in tcx.mir_keys(()) {
        if !matches!(
            tcx.coroutine_kind(local_def_id),
            Some(CoroutineKind::Desugared(
                CoroutineDesugaring::Async | CoroutineDesugaring::AsyncGen,
                _
            ))
        ) {
            continue;
        }
        let def_id = local_def_id.to_def_id();
        if !tcx.is_mir_available(def_id) {
            continue;
        }
        if !coroutine_may_hold_guard(tcx, local_def_id, &finder, &mut root_may_hold_guard) {
            continue;
        }
        let body = tcx.optimized_mir(def_id);
        let Some(layout) = body.coroutine_layout_raw() else {
            continue;
        };

        // Pre-classify each saved local in this coroutine once.
        let mut forbidden: BTreeMap<usize, Rc<str>> = BTreeMap::new();
        for (saved_local, saved_ty) in layout.field_tys.iter_enumerated() {
            if let Some(hit) = finder.find(saved_ty.ty) {
                forbidden.insert(saved_local.as_usize(), hit);
            }
        }
        if forbidden.is_empty() {
            continue;
        }

        let module = keys.module_path(def_id);
        let holder = keys.holder(def_id);

        // Inspect only real suspend variants (indices >= RESERVED_COROUTINE_VARIANTS).
        for (variant_idx, fields) in layout
            .variant_fields
            .iter_enumerated()
            .skip(RESERVED_COROUTINE_VARIANTS)
        {
            let await_span = layout.variant_source_info[variant_idx].span;
            let await_loc = match paths.span_location(tcx, await_span) {
                (Some(file), line, column) => Some(RawAwaitSite { file, line, column }),
                _ => None,
            };

            for &saved_local in fields {
                let Some(guard_type) = forbidden.get(&saved_local.as_usize()) else {
                    continue;
                };
                let guard_span = layout.field_tys[saved_local].source_info.span;
                let Some((loc_span, file, line, column)) =
                    guard_location(tcx, paths, guard_span, await_span, await_loc.as_ref())
                else {
                    continue;
                };
                let key = GroupKey {
                    file,
                    line,
                    column,
                    guard_type: guard_type.as_ref().to_owned(),
                };
                let entry = grouped.entry(key).or_insert_with(|| GroupValue {
                    end: span_end(tcx, loc_span),
                    module: module.clone(),
                    holder: holder.clone(),
                    await_sites: BTreeSet::new(),
                });
                if let Some(site) = &await_loc {
                    entry.await_sites.insert(site.clone());
                }
            }
        }
    }

    grouped
        .into_iter()
        .map(|(key, value)| RawHeldAcrossAwait {
            file: key.file,
            line: key.line,
            column: key.column,
            end: value.end,
            module: value.module,
            holder: value.holder,
            guard_type: key.guard_type,
            await_sites: value.await_sites.into_iter().collect(),
        })
        .collect()
}

/// Locates a saved guard local in the workspace, skipping guards synthesized by macros (such as
/// `#[wasm_bindgen]` `async` shims) while keeping user-written guards held across macro-expanded
/// `.await` sites.
fn guard_location(
    tcx: TyCtxt<'_>,
    paths: &FilePathCache,
    guard_span: rustc_span::Span,
    await_span: rustc_span::Span,
    await_loc: Option<&RawAwaitSite>,
) -> Option<(rustc_span::Span, String, u32, u32)> {
    if hir_util::is_macro_expansion(guard_span) {
        return None;
    }
    if !guard_span.is_dummy()
        && let (Some(file), line, column) = paths.span_location(tcx, guard_span)
    {
        return Some((guard_span, file, line, column));
    }
    if await_span.is_dummy() || hir_util::is_macro_expansion(await_span) {
        return None;
    }
    await_loc.map(|site| (await_span, site.file.clone(), site.line, site.column))
}

/// Conservative pre-filter using already-computed HIR type-checking results to skip
/// `tcx.optimized_mir` on async bodies that never touch any guard type.
fn coroutine_may_hold_guard<'tcx>(
    tcx: TyCtxt<'tcx>,
    local_def_id: LocalDefId,
    finder: &GuardFinder<'_, 'tcx>,
    root_cache: &mut HashMap<LocalDefId, bool>,
) -> bool {
    let root = tcx.typeck_root_def_id_local(local_def_id);
    if !tcx.has_typeck_results(root) {
        return true;
    }
    let root_has_guard = *root_cache.entry(root).or_insert_with(|| {
        let typeck = tcx.typeck(root);
        let in_nodes = typeck
            .node_types()
            .items()
            .any(|(_, &ty)| finder.contains(ty));
        if in_nodes {
            return true;
        }
        let in_adjustments = typeck
            .adjustments()
            .items()
            .any(|(_, adjs)| adjs.iter().any(|adj| finder.contains(adj.target)));
        if in_adjustments {
            return true;
        }
        if matches!(tcx.def_kind(root), DefKind::Fn | DefKind::AssocFn) {
            let sig = tcx
                .fn_sig(root)
                .instantiate_identity()
                .skip_normalization()
                .skip_binder();
            if sig.inputs_and_output.iter().any(|ty| finder.contains(ty)) {
                return true;
            }
        }
        false
    });
    if root_has_guard {
        return true;
    }
    let typeck = tcx.typeck(root);
    typeck
        .closure_min_captures_flattened(local_def_id)
        .any(|capture| finder.contains(capture.place.ty()))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    file: String,
    line: u32,
    column: u32,
    guard_type: String,
}

struct GroupValue {
    end: (u32, u32),
    module: Vec<String>,
    holder: Option<korsai::wire::CanonicalKey>,
    await_sites: BTreeSet<RawAwaitSite>,
}

struct GuardFinder<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    models: &'a ActiveModels,
    /// Exact results for `find`: a cached `None` is proven guard-free without hitting a depth
    /// cutoff or cycle, so it is valid at any recursion depth.
    /// Uses `RefCell` so `UnordItems::any` (`Fn`) can query while memoizing pure lookups.
    cache: RefCell<HashMap<Ty<'tcx>, Option<Rc<str>>>>,
}

impl<'a, 'tcx> GuardFinder<'a, 'tcx> {
    fn new(tcx: TyCtxt<'tcx>, models: &'a ActiveModels) -> Self {
        Self {
            tcx,
            models,
            cache: RefCell::new(HashMap::new()),
        }
    }

    fn contains(&self, ty: Ty<'tcx>) -> bool {
        if let Some(cached) = self.cache.borrow().get(&ty) {
            return cached.is_some();
        }
        self.find(ty).is_some()
    }

    fn find(&self, ty: Ty<'tcx>) -> Option<Rc<str>> {
        if let Some(cached) = self.cache.borrow().get(&ty) {
            return cached.clone();
        }
        let mut visited = HashSet::new();
        let mut hit_limit = false;
        let result = self.find_inner(ty, 0, &mut visited, &mut hit_limit);
        if !hit_limit || result.is_some() {
            self.cache.borrow_mut().insert(ty, result.clone());
        }
        result
    }

    /// Checks whether `ty` is (or owns by value) a non-suspendable guard type.
    fn find_inner(
        &self,
        ty: Ty<'tcx>,
        depth: usize,
        visited: &mut HashSet<DefId>,
        hit_limit: &mut bool,
    ) -> Option<Rc<str>> {
        if depth > MAX_TYPE_DEPTH {
            *hit_limit = true;
            return None;
        }
        if depth > 0
            && let Some(cached) = self.cache.borrow().get(&ty)
        {
            return cached.clone();
        }
        let mut sub_limit = false;
        let result: Option<Rc<str>> = match ty.kind() {
            ty::Adt(adt, args) => {
                let did = adt.did();
                if let Some(&path) = paths::lookup(self.tcx, did, &STD_GUARDS, |&entry| entry) {
                    Some(Rc::from(path))
                } else if let Some(matched) =
                    paths::lookup_set(self.tcx, did, &self.models.held_across_await.types)
                {
                    Some(Rc::from(paths::display_matched_call(
                        self.tcx, did, matched,
                    )))
                } else if adt.is_phantom_data() {
                    None
                } else if adt.is_box() || paths::matches(self.tcx, did, &OWNING_COLLECTIONS) {
                    args.types().find_map(|inner| {
                        self.find_inner(inner, depth + 1, visited, &mut sub_limit)
                    })
                } else if adt.is_struct() || adt.is_enum() {
                    if visited.insert(did) {
                        let found = adt.all_fields().find_map(|field| {
                            let field_ty = field.ty(self.tcx, args).skip_normalization();
                            self.find_inner(field_ty, depth + 1, visited, &mut sub_limit)
                        });
                        visited.remove(&did);
                        found
                    } else {
                        sub_limit = true;
                        None
                    }
                } else {
                    None
                }
            }
            ty::Tuple(elems) => elems
                .iter()
                .find_map(|elem| self.find_inner(elem, depth + 1, visited, &mut sub_limit)),
            ty::Array(elem, _) => self.find_inner(elem, depth + 1, visited, &mut sub_limit),
            ty::Closure(_, args) => args
                .as_closure()
                .upvar_tys()
                .iter()
                .find_map(|upvar| self.find_inner(upvar, depth + 1, visited, &mut sub_limit)),
            _ => None,
        };
        if sub_limit {
            *hit_limit = true;
        } else if result.is_none() {
            self.cache.borrow_mut().insert(ty, None);
        }
        result
    }
}
