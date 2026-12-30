use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::mem::discriminant;

use rustc_hir as hir;
use rustc_hir::def::{CtorOf, DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_middle::ty::print::with_no_trimmed_paths;
use rustc_middle::ty::{self, GenericArgKind, Ty, TyCtxt};

use korsai::wire::{CanonicalKey, StableHash, TargetInfo, WireItemKind, WorkspacePlan};

pub mod expansion;
pub mod interface;
mod moved;

use moved::MovedBodies;

pub struct KeyBuilder<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    current_package: &'a str,
    /// Leading module segment for items defined in this target, `None` for the package's
    /// primary target (see [`target_segment`]).
    target_segment: Option<String>,
    lib_crate_to_package: HashMap<&'a str, &'a str>,
    key_cache: RefCell<HashMap<DefId, Option<CanonicalKey>>>,
    module_path_cache: RefCell<HashMap<DefId, Vec<String>>>,
    pub moved: MovedBodies,
}

impl<'a, 'tcx> KeyBuilder<'a, 'tcx> {
    pub fn new(tcx: TyCtxt<'tcx>, plan: &'a WorkspacePlan, target: &'a TargetInfo) -> Self {
        let mut lib_crate_to_package = HashMap::new();
        for pkg in &plan.packages {
            if let Some(lib_crate) = &pkg.lib_crate {
                lib_crate_to_package.insert(lib_crate.as_str(), pkg.package.as_str());
            }
        }
        Self {
            tcx,
            current_package: &target.package,
            target_segment: target_segment(target),
            lib_crate_to_package,
            key_cache: RefCell::new(HashMap::new()),
            module_path_cache: RefCell::new(HashMap::new()),
            moved: MovedBodies::new(tcx),
        }
    }

    /// Module path of this target's crate root: empty for the primary target, otherwise the
    /// target discriminator segment.
    pub fn root_path(&self) -> Vec<String> {
        self.target_segment.iter().cloned().collect()
    }

    /// How the paths of this target's own items start when it is not the library: with the package,
    /// since other packages can have a target of the same name.
    pub fn target_path(&self) -> Option<String> {
        let segment = self.target_segment.as_ref()?;
        Some(format!("{}::{segment}", self.current_package))
    }

    pub fn package_for_def(&self, def_id: DefId) -> Option<&'a str> {
        if def_id.is_local() {
            return Some(self.current_package);
        }
        let krate = self.tcx.crate_name(def_id.krate);
        self.lib_crate_to_package.get(krate.as_str()).copied()
    }

    pub fn is_workspace_def(&self, def_id: DefId) -> bool {
        self.package_for_def(def_id).is_some()
    }

    pub fn module_path(&self, def_id: DefId) -> Vec<String> {
        if let Some(cached) = self.module_path_cache.borrow().get(&def_id) {
            return cached.clone();
        }
        let mut path = Vec::new();
        let local = def_id.is_local();
        let mut cursor = if matches!(self.tcx.def_kind(def_id), DefKind::Mod) {
            Some(def_id)
        } else {
            self.tcx.opt_parent(def_id)
        };
        while let Some(id) = cursor {
            if matches!(self.tcx.def_kind(id), DefKind::Mod) && !id.is_crate_root() {
                path.push(self.tcx.item_name(id).as_str().to_owned());
            }
            cursor = self.tcx.opt_parent(id);
        }
        if local && let Some(segment) = &self.target_segment {
            path.push(segment.clone());
        }
        path.reverse();
        self.module_path_cache
            .borrow_mut()
            .insert(def_id, path.clone());
        path
    }

    pub fn is_top_level_def(&self, def_id: DefId) -> bool {
        let mut cursor = self.tcx.opt_parent(def_id);
        while let Some(parent) = cursor {
            match self.tcx.def_kind(parent) {
                DefKind::Mod => return true,
                DefKind::Struct
                | DefKind::Enum
                | DefKind::Union
                | DefKind::Variant
                | DefKind::Trait
                | DefKind::Impl { .. } => {
                    cursor = self.tcx.opt_parent(parent);
                }
                _ => return false,
            }
        }
        false
    }

    /// The nearest item with a key that holds `def_id` (closures and nested functions speak
    /// for the item they are written in, and a moved body for its function).
    pub fn holder(&self, def_id: DefId) -> Option<CanonicalKey> {
        let mut cursor = Some(def_id);
        while let Some(def_id) = cursor {
            let def_id = def_id
                .as_local()
                .and_then(|local| self.moved.written_for(local))
                .map_or(def_id, LocalDefId::to_def_id);
            if let Some(key) = self.key_for_def(def_id) {
                return Some(key);
            }
            cursor = self.tcx.opt_parent(def_id);
        }
        None
    }

    pub fn key_for_def(&self, def_id: DefId) -> Option<CanonicalKey> {
        if let Some(cached) = self.key_cache.borrow().get(&def_id) {
            return cached.clone();
        }
        let computed = self.compute_key_for_def(def_id);
        self.key_cache.borrow_mut().insert(def_id, computed.clone());
        computed
    }

    fn compute_key_for_def(&self, def_id: DefId) -> Option<CanonicalKey> {
        let package = self.package_for_def(def_id)?;
        if !self.is_top_level_def(def_id) {
            return None;
        }
        let def_id = match self.tcx.def_kind(def_id) {
            DefKind::Ctor(CtorOf::Struct | CtorOf::Variant, _) => self.tcx.parent(def_id),
            _ => def_id,
        };
        let (kind, name) = self.kind_and_name(def_id)?;
        let module = self.module_path(def_id);
        Some(CanonicalKey {
            package: package.to_owned(),
            module,
            kind,
            name,
        })
    }

    fn kind_and_name(&self, def_id: DefId) -> Option<(WireItemKind, String)> {
        let def_kind = self.tcx.def_kind(def_id);
        match def_kind {
            DefKind::Struct
            | DefKind::Enum
            | DefKind::Union
            | DefKind::Trait
            | DefKind::TyAlias => Some((
                WireItemKind::Type,
                self.tcx.item_name(def_id).as_str().to_owned(),
            )),
            DefKind::Variant => {
                let enum_did = self.tcx.parent(def_id);
                let name = format!(
                    "{}::{}",
                    self.tcx.item_name(enum_did),
                    self.tcx.item_name(def_id)
                );
                Some((WireItemKind::Variant, name))
            }
            DefKind::Field => {
                let parent_did = self.tcx.parent(def_id);
                let field_name = self.tcx.item_name(def_id);
                let prefix = match self.tcx.def_kind(parent_did) {
                    DefKind::Variant => {
                        let enum_did = self.tcx.parent(parent_did);
                        format!(
                            "{}::{}",
                            self.tcx.item_name(enum_did),
                            self.tcx.item_name(parent_did)
                        )
                    }
                    _ => self.tcx.item_name(parent_did).as_str().to_owned(),
                };
                Some((WireItemKind::Field, format!("{prefix}::{field_name}")))
            }
            DefKind::Fn => Some((
                WireItemKind::Function,
                self.tcx.item_name(def_id).as_str().to_owned(),
            )),
            DefKind::Const | DefKind::Static { .. } => Some((
                WireItemKind::Constant,
                self.tcx.item_name(def_id).as_str().to_owned(),
            )),
            DefKind::Impl { .. } => Some((WireItemKind::Impl, self.impl_name(def_id))),
            DefKind::AssocFn | DefKind::AssocConst | DefKind::AssocTy => {
                let parent_did = self.tcx.parent(def_id);
                let prefix = match self.tcx.def_kind(parent_did) {
                    DefKind::Trait => self.tcx.item_name(parent_did).as_str().to_owned(),
                    DefKind::Impl { .. } => self.impl_assoc_prefix(parent_did),
                    _ => return None,
                };
                let kind = match def_kind {
                    DefKind::AssocFn => WireItemKind::Function,
                    DefKind::AssocConst => WireItemKind::Constant,
                    DefKind::AssocTy => WireItemKind::Type,
                    _ => return None,
                };
                Some((kind, format!("{prefix}::{}", self.tcx.item_name(def_id))))
            }
            _ => None,
        }
    }

    pub fn parent_of_def(&self, def_id: DefId) -> Option<CanonicalKey> {
        let def_kind = self.tcx.def_kind(def_id);
        match def_kind {
            DefKind::Variant | DefKind::Field => self.key_for_def(self.tcx.parent(def_id)),
            DefKind::Impl { .. } => self.local_impl_target(def_id),
            DefKind::AssocFn | DefKind::AssocConst | DefKind::AssocTy => {
                let container = self.tcx.parent(def_id);
                match self.tcx.def_kind(container) {
                    DefKind::Trait => self.key_for_def(container),
                    DefKind::Impl { .. } => self
                        .local_impl_target(container)
                        .or_else(|| self.key_for_def(container)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn local_impl_target(&self, impl_did: DefId) -> Option<CanonicalKey> {
        let impl_pkg = self.package_for_def(impl_did)?;
        let ty::Adt(adt_def, _) = self.impl_self_ty(impl_did).kind() else {
            return None;
        };
        let adt_pkg = self.package_for_def(adt_def.did())?;
        if adt_pkg != impl_pkg {
            return None;
        }
        self.key_for_def(adt_def.did())
    }

    fn impl_self_ty(&self, impl_did: DefId) -> Ty<'tcx> {
        self.tcx
            .type_of(impl_did)
            .instantiate_identity()
            .skip_normalization()
            .peel_refs()
    }

    fn trait_impl_text(&self, impl_did: DefId, self_ty: Ty<'tcx>) -> Option<String> {
        let tr = self.tcx.impl_opt_trait_ref(impl_did)?;
        let trait_ref = tr.instantiate_identity().skip_normalization();
        let trait_name = self.tcx.item_name(trait_ref.def_id);
        let args = self.args_text(trait_ref.args.iter().skip(1));
        Some(format!("<{} as {trait_name}{args}>", self.ty_text(self_ty)))
    }

    /// Canonical name of an `impl` item itself (`impl Foo<u8>` or `<Svc as Handler<u8>>`).
    ///
    /// Generic arguments of the trait and of the self type are part of the name, so
    /// `impl Handler<u8> for Svc` and `impl Handler<u16> for Svc` stay apart, as do
    /// `impl Foo<u8>` and `impl Foo<u16>`. Lifetimes are left out.
    fn impl_name(&self, impl_did: DefId) -> String {
        let self_ty = self.impl_self_ty(impl_did);
        self.trait_impl_text(impl_did, self_ty)
            .unwrap_or_else(|| format!("impl {}", self.ty_text(self_ty)))
    }

    /// Prefix for associated items of an `impl` block. An inherent impl over the type's own
    /// parameters keeps the bare type name (`Foo::new`); a concrete instantiation spells it out
    /// (`Foo<u8>::new`).
    fn impl_assoc_prefix(&self, impl_did: DefId) -> String {
        let self_ty = self.impl_self_ty(impl_did);
        if let Some(trait_text) = self.trait_impl_text(impl_did, self_ty) {
            return trait_text;
        }
        match self_ty.kind() {
            ty::Adt(adt_def, args)
                if args.types().all(|arg| matches!(arg.kind(), ty::Param(_)))
                    && args
                        .consts()
                        .all(|arg| matches!(arg.kind(), ty::ConstKind::Param(_))) =>
            {
                self.tcx.item_name(adt_def.did()).as_str().to_owned()
            }
            _ => self.ty_text(self_ty),
        }
    }

    /// Stable text for a type in an impl key: item names instead of paths, no lifetimes, no hashes.
    fn ty_text(&self, ty: Ty<'tcx>) -> String {
        match ty.kind() {
            ty::Adt(adt_def, args) => format!(
                "{}{}",
                self.tcx.item_name(adt_def.did()),
                self.args_text(args.iter())
            ),
            ty::Ref(_, inner, mutbl) => {
                let prefix = if mutbl.is_mut() { "&mut " } else { "&" };
                format!("{prefix}{}", self.ty_text(inner))
            }
            ty::RawPtr(inner, mutbl) => {
                let prefix = if mutbl.is_mut() { "*mut " } else { "*const " };
                format!("{prefix}{}", self.ty_text(inner))
            }
            ty::Slice(inner) => format!("[{}]", self.ty_text(inner)),
            ty::Array(inner, len) => format!("[{}; {}]", self.ty_text(inner), self.const_text(len)),
            ty::Tuple(fields) => {
                let rendered: Vec<String> =
                    fields.iter().map(|field| self.ty_text(field)).collect();
                if rendered.len() == 1 {
                    format!("({},)", rendered[0])
                } else {
                    format!("({})", rendered.join(", "))
                }
            }
            ty::Param(param) => param.name.as_str().to_owned(),
            _ => {
                let erased = self.tcx.erase_and_anonymize_regions(ty);
                let _no_trimmed = ty::print::NoTrimmedGuard::new();
                let _no_visible = ty::print::NoVisibleGuard::new();
                erased.to_string()
            }
        }
    }

    fn const_text(&self, ct: ty::Const<'tcx>) -> String {
        let _no_trimmed = ty::print::NoTrimmedGuard::new();
        let _no_visible = ty::print::NoVisibleGuard::new();
        self.tcx.erase_and_anonymize_regions(ct).to_string()
    }

    /// `<A, B>` for the type and const arguments, empty when there are none.
    fn args_text(&self, args: impl Iterator<Item = ty::GenericArg<'tcx>>) -> String {
        let rendered: Vec<String> = args
            .filter_map(|arg| match arg.kind() {
                GenericArgKind::Type(ty) => Some(self.ty_text(ty)),
                GenericArgKind::Const(ct) => Some(self.const_text(ct)),
                GenericArgKind::Lifetime(_) => None,
            })
            .collect();
        if rendered.is_empty() {
            String::new()
        } else {
            format!("<{}>", rendered.join(", "))
        }
    }

    fn collect_ty_keys(&self, mut pending: Vec<Ty<'tcx>>, found: &mut BTreeSet<CanonicalKey>) {
        while let Some(ty) = pending.pop() {
            for arg in ty.walk() {
                let GenericArgKind::Type(part) = arg.kind() else {
                    continue;
                };
                match part.kind() {
                    ty::Adt(adt, _) => found.extend(self.key_for_def(adt.did())),
                    ty::Alias(_, alias) => {
                        if let ty::Opaque { def_id } = alias.kind {
                            pending.extend(opaque_outputs(self.tcx, def_id));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Workspace types, aliases and traits named by a function or trait-method signature.
    pub fn fn_sig_types(&self, owner: LocalDefId) -> Vec<CanonicalKey> {
        let sig = self
            .tcx
            .fn_sig(owner)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder();
        let mut found = BTreeSet::new();
        self.collect_ty_keys(sig.inputs_and_output.iter().collect(), &mut found);
        let node = self.tcx.hir_node_by_def_id(owner);
        let mut written = WrittenPaths {
            keys: self,
            found: &mut found,
        };
        if let Some(decl) = node.fn_decl() {
            intravisit::walk_fn_decl(&mut written, decl);
        }
        if let Some(generics) = node.generics() {
            written.visit_generics(generics);
        }
        found.into_iter().collect()
    }

    /// Workspace types, aliases and traits named by a typed HIR item (field, `const`, `static`).
    pub fn ty_item_sig_types(
        &self,
        ty: Ty<'tcx>,
        hir_ty: &'tcx hir::Ty<'tcx>,
    ) -> Vec<CanonicalKey> {
        let mut found = BTreeSet::new();
        self.collect_ty_keys(vec![ty], &mut found);
        let mut written = WrittenPaths {
            keys: self,
            found: &mut found,
        };
        written.visit_ty_unambig(hir_ty);
        found.into_iter().collect()
    }

    /// Workspace types, aliases and traits written in HIR generics, bounds, and an optional default type.
    pub fn hir_bounds_sig_types(
        &self,
        generics: &'tcx hir::Generics<'tcx>,
        bounds: &'tcx [hir::GenericBound<'tcx>],
        default_ty: Option<&'tcx hir::Ty<'tcx>>,
    ) -> Vec<CanonicalKey> {
        let mut found = BTreeSet::new();
        let mut written = WrittenPaths {
            keys: self,
            found: &mut found,
        };
        written.visit_generics(generics);
        for bound in bounds {
            written.visit_param_bound(bound);
        }
        if let Some(ty) = default_ty {
            written.visit_ty_unambig(ty);
        }
        found.into_iter().collect()
    }
}

struct WrittenPaths<'a, 'b, 'tcx> {
    keys: &'a KeyBuilder<'b, 'tcx>,
    found: &'a mut BTreeSet<CanonicalKey>,
}

impl<'tcx> Visitor<'tcx> for WrittenPaths<'_, '_, 'tcx> {
    fn visit_path(&mut self, path: &hir::Path<'tcx>, _id: hir::HirId) {
        if let Res::Def(
            DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::TyAlias | DefKind::Trait,
            did,
        ) = path.res
        {
            self.found.extend(self.keys.key_for_def(did));
        }
        intravisit::walk_path(self, path);
    }
}

fn opaque_outputs(tcx: TyCtxt<'_>, opaque: DefId) -> Vec<Ty<'_>> {
    tcx.explicit_item_bounds(opaque)
        .skip_binder()
        .iter()
        .filter_map(|(clause, _)| match clause.kind().skip_binder() {
            ty::ClauseKind::Projection(projection) => projection.term.as_type(),
            _ => None,
        })
        .collect()
}

/// Leading module segment for the items of a non-library target.
///
/// Every target of a package shares the package name, and module paths start at each crate
/// root, so `src/bin/tool/util.rs` (`mod util;` in the bin) and `src/util.rs` (`mod util;` in the
/// lib) would otherwise get the same keys and merge. The library (compiled normally or with
/// `--test`) keeps plain paths; every other target gets `bin:<name>`, `build-script:<name>`,
/// `example:<name>`, `test:<name>` or `bench:<name>` in front. Items a target uses from the
/// library through the extern crate are not local and keep the library's keys. Phase 2
/// (`facts::merge`) folds a target back into the plain namespace when none of its items
/// disagrees with one the package already has, so the segment only shows up in diagnostics
/// (`app::bin:tool::util::helper`) when it is needed to tell two definitions apart.
fn target_segment(target: &TargetInfo) -> Option<String> {
    let kind = target.target_kind.segment()?;
    Some(format!("{kind}:{}", target.crate_name))
}

/// A definition by its crate and full definition path, equal in every unit that names it
/// (`alloc::vec::{impl#1}::len`, `math::lerp`).
pub fn def_token(tcx: TyCtxt<'_>, did: DefId) -> String {
    format!(
        "{}{}",
        tcx.crate_name(did.krate),
        tcx.def_path(did).to_string_no_crate_verbose()
    )
}

/// Adds a generic argument to `hash` with lifetimes left out, equal in every unit: definitions
/// go in as [`def_token`], generic parameters by index, constants, `dyn` types and aliases as
/// their text.
pub fn hash_arg<'tcx>(
    tcx: TyCtxt<'tcx>,
    hash: StableHash,
    arg: ty::GenericArg<'tcx>,
) -> StableHash {
    arg.walk().fold(hash, |hash, arg| {
        if let Some(constant) = arg.as_const() {
            return hash.field(with_no_trimmed_paths!(constant.to_string()).as_bytes());
        }
        let Some(part) = arg.as_type() else {
            return hash;
        };
        let kind = part.kind();
        let hash = feed(hash, &discriminant(&kind));
        match kind {
            ty::Adt(adt, _) => hash.field(def_token(tcx, adt.did()).as_bytes()),
            ty::Foreign(did)
            | ty::FnDef(did, _)
            | ty::Closure(did, _)
            | ty::CoroutineClosure(did, _)
            | ty::Coroutine(did, _) => hash.field(def_token(tcx, did).as_bytes()),
            ty::Param(param) => hash.bytes(&param.index.to_le_bytes()),
            ty::Ref(_, _, mutability) | ty::RawPtr(_, mutability) => {
                feed(hash, &discriminant(&mutability))
            }
            ty::Dynamic(..) | ty::Alias(..) => {
                hash.field(with_no_trimmed_paths!(part.to_string()).as_bytes())
            }
            _ if part.is_primitive() => hash.field(part.to_string().as_bytes()),
            _ => hash,
        }
    })
}

/// Feeds a `Hash` value into a `StableHash`. Only values without interned symbols, spans or
/// ids go through it, so the bytes are the same in every unit.
struct Feed(StableHash);

impl Hasher for Feed {
    fn write(&mut self, bytes: &[u8]) {
        self.0 = self.0.bytes(bytes);
    }

    fn finish(&self) -> u64 {
        self.0.finish()
    }
}

pub(crate) fn feed(hash: StableHash, value: &impl Hash) -> StableHash {
    let mut feed = Feed(hash);
    value.hash(&mut feed);
    feed.0
}
