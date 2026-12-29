use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::source::NameUse;

use super::facts::{
    RawAccessor, RawBlockingCall, RawBodySize, RawBoolArg, RawBoundSite, RawClock, RawClockContext,
    RawConfigField, RawConfigUse, RawConversion, RawCrateAllow, RawDetachedTask, RawDispatch,
    RawEnvGateCall, RawErrorTextCall, RawErrorTextMatch, RawErrorTextParamMatch, RawFieldRead,
    RawFile, RawForcedClone, RawForwarder, RawGenericParam, RawHandedCode, RawHeldAcrossAwait,
    RawImportPath, RawInstantiation, RawItem, RawJsonAccess, RawLayerFn, RawLayerType,
    RawLockSection, RawLogSwallow, RawModule, RawNeedlessClone, RawNewPointer, RawOffloadParam,
    RawPanicSite, RawPointerType, RawReadParam, RawReexport, RawRef, RawSourceErasure, RawStubFn,
    RawSwallowedError, RawTraitImpl, RawTraitInfo, RawTupleIndex, References, entry,
};
use super::{
    CanonicalKey, CrateFacts, ItemFlags, RawCode, RawCodeLabel, RefFlags, Role, TargetKind,
    WireAccess, WireFieldFacts, WireItemKind, WirePoint, WireShape, WireVis,
};

#[derive(Serialize)]
struct CompactKeyRef<'a>(u32, u32, u8, &'a str);

#[derive(Deserialize)]
struct CompactKey(u32, u32, u8, String);

#[derive(Clone, Copy, Serialize, Deserialize)]
struct CompactRef(u32, u32, u32, u32, Option<u32>, u32, u16);

#[derive(Serialize)]
struct CompactItemRef<'a> {
    k: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    o: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    p: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    f: Option<u32>,
    l: u32,
    c: u32,
    #[serde(skip_serializing_if = "is_zero_u16")]
    fl: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    fd: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ca: Option<&'a RawCrateAllow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vs: Option<u32>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    cf: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    pa: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ex: Option<(u32, u32, u32, u32)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    st: Vec<u32>,
}

#[derive(Deserialize)]
struct CompactItem {
    k: u32,
    #[serde(default)]
    o: Option<u32>,
    #[serde(default)]
    p: Option<u32>,
    #[serde(default)]
    f: Option<u32>,
    l: u32,
    c: u32,
    #[serde(default)]
    fl: u16,
    #[serde(default)]
    fd: Option<u8>,
    #[serde(default)]
    ca: Option<RawCrateAllow>,
    #[serde(default)]
    vs: Option<u32>,
    #[serde(default)]
    cf: Vec<String>,
    #[serde(default)]
    pa: Option<(u32, u32)>,
    #[serde(default)]
    ex: Option<(u32, u32, u32, u32)>,
    #[serde(default)]
    st: Vec<u32>,
}

macro_rules! define_compact_crate_facts {
    ($($field:ident : $ty:ty),* $(,)?) => {
        #[derive(Serialize)]
        struct CompactCrateFactsRef<'a> {
            wire_version: u32,
            package: &'a str,
            target_src: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            role: Option<Role>,
            target_kind: TargetKind,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            is_test_harness: bool,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            str_tbl: Vec<&'a str>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            mod_tbl: Vec<&'a [String]>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            key_tbl: Vec<CompactKeyRef<'a>>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            items: Vec<CompactItemRef<'a>>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            references: Vec<CompactRef>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            derive_used: Vec<u32>,
            $(
                #[serde(skip_serializing_if = "slice_is_empty")]
                $field: &'a [$ty],
            )*
        }

        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct CompactCrateFacts {
            wire_version: u32,
            package: String,
            target_src: String,
            role: Option<Role>,
            target_kind: TargetKind,
            is_test_harness: bool,
            str_tbl: Vec<String>,
            mod_tbl: Vec<Vec<String>>,
            key_tbl: Vec<CompactKey>,
            items: Vec<CompactItem>,
            references: Vec<CompactRef>,
            derive_used: Vec<u32>,
            $(
                $field: Vec<$ty>,
            )*
        }

        impl Serialize for CrateFacts {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut interner = WireInterner::default();
                let items = self
                    .items
                    .iter()
                    .map(|item| pack_item(&mut interner, item))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(serde::ser::Error::custom)?;
                let references = pack_refs(&mut interner, &self.references)
                    .map_err(serde::ser::Error::custom)?;
                let derive_used = self
                    .derive_used
                    .iter()
                    .map(|key| interner.key(key))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(serde::ser::Error::custom)?;
                let compact = CompactCrateFactsRef {
                    wire_version: self.wire_version,
                    package: &self.package,
                    target_src: &self.target_src,
                    role: self.role,
                    target_kind: self.target_kind,
                    is_test_harness: self.is_test_harness,
                    str_tbl: interner.strings,
                    mod_tbl: interner.modules,
                    key_tbl: interner.keys,
                    items,
                    references,
                    derive_used,
                    $($field: &self.$field,)*
                };
                compact.serialize(serializer)
            }
        }

        impl<'de> Deserialize<'de> for CrateFacts {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let compact = CompactCrateFacts::deserialize(deserializer)?;
                let keys = resolve_keys(&compact.str_tbl, &compact.mod_tbl, compact.key_tbl)
                    .map_err(serde::de::Error::custom)?;
                let items = compact
                    .items
                    .into_iter()
                    .map(|item| unpack_item(item, &compact.str_tbl, &compact.mod_tbl, &keys))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(serde::de::Error::custom)?;
                let derive_used = compact
                    .derive_used
                    .into_iter()
                    .map(|id| lookup(&keys, id, "key").cloned())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(serde::de::Error::custom)?;
                let refs = compact
                    .references
                    .into_iter()
                    .map(|reference| {
                        unpack_ref(reference, &compact.str_tbl, &compact.mod_tbl, &keys)
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(serde::de::Error::custom)?;
                let references = References {
                    files: compact.str_tbl,
                    modules: compact.mod_tbl,
                    keys,
                    refs,
                };
                Ok(CrateFacts {
                    wire_version: compact.wire_version,
                    package: compact.package,
                    target_src: compact.target_src,
                    role: compact.role,
                    target_kind: compact.target_kind,
                    is_test_harness: compact.is_test_harness,
                    items,
                    references,
                    derive_used,
                    $($field: compact.$field,)*
                })
            }
        }
    };
}

define_compact_crate_facts!(
    modules: RawModule,
    files: RawFile,
    forwarders: RawForwarder,
    accessors: RawAccessor,
    clocks: RawClock,
    clock_contexts: RawClockContext,
    env_gate_calls: RawEnvGateCall,
    swallowed_errors: RawSwallowedError,
    blocking_calls: RawBlockingCall,
    offload_params: RawOffloadParam,
    handed_code: RawHandedCode,
    error_text_matches: RawErrorTextMatch,
    error_text_calls: RawErrorTextCall,
    error_text_param_matches: RawErrorTextParamMatch,
    traits: RawTraitInfo,
    trait_impls: RawTraitImpl,
    left_out_names: NameUse,
    log_swallows: RawLogSwallow,
    source_erasures: RawSourceErasure,
    needless_clones: RawNeedlessClone,
    forced_clones: RawForcedClone,
    read_params: RawReadParam,
    fn_values: CanonicalKey,
    new_pointers: RawNewPointer,
    pointer_types: RawPointerType,
    faithful_clones: CanonicalKey,
    detached_tasks: RawDetachedTask,
    held_across_await: RawHeldAcrossAwait,
    stub_fns: RawStubFn,
    config_fields: RawConfigField,
    field_reads: RawFieldRead,
    config_uses: RawConfigUse,
    layer_fns: RawLayerFn,
    layer_types: RawLayerType,
    conversions: RawConversion,
    reexports: RawReexport,
    import_paths: RawImportPath,
    bool_args: RawBoolArg,
    body_sizes: RawBodySize,
    code_labels: RawCodeLabel,
    codes: RawCode,
    tuple_indexes: RawTupleIndex,
    panic_sites: RawPanicSite,
    lock_sections: RawLockSection,
    dispatches: RawDispatch,
    generic_params: RawGenericParam,
    instantiations: RawInstantiation,
    bound_sites: RawBoundSite,
    json_accesses: RawJsonAccess,
);

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference to `skip_serializing_if`"
)]
fn is_zero_u16(value: &u16) -> bool {
    *value == 0
}

fn slice_is_empty<T>(slice: &[T]) -> bool {
    slice.is_empty()
}

fn item_kind_to_u8(kind: WireItemKind) -> u8 {
    match kind {
        WireItemKind::Type => 0,
        WireItemKind::Impl => 1,
        WireItemKind::Function => 2,
        WireItemKind::Field => 3,
        WireItemKind::Variant => 4,
        WireItemKind::Constant => 5,
    }
}

fn item_kind_from_u8(code: u8) -> Result<WireItemKind, &'static str> {
    match code {
        0 => Ok(WireItemKind::Type),
        1 => Ok(WireItemKind::Impl),
        2 => Ok(WireItemKind::Function),
        3 => Ok(WireItemKind::Field),
        4 => Ok(WireItemKind::Variant),
        5 => Ok(WireItemKind::Constant),
        _ => Err("invalid WireItemKind code"),
    }
}

fn access_to_u8(access: WireAccess) -> u8 {
    match access {
        WireAccess::CopyOrRead => 0,
        WireAccess::SharedBorrow => 1,
        WireAccess::MethodCall => 2,
        WireAccess::Work => 3,
    }
}

fn access_from_u8(code: u8) -> Result<WireAccess, &'static str> {
    match code {
        0 => Ok(WireAccess::CopyOrRead),
        1 => Ok(WireAccess::SharedBorrow),
        2 => Ok(WireAccess::MethodCall),
        3 => Ok(WireAccess::Work),
        _ => Err("invalid WireAccess code"),
    }
}

fn vis_to_u16(vis: WireVis) -> u16 {
    match vis {
        WireVis::Private => 0,
        WireVis::Public => 1,
        WireVis::Crate => 2,
        WireVis::Restricted => 3,
    }
}

fn vis_from_u16(code: u16) -> Result<WireVis, &'static str> {
    match code {
        0 => Ok(WireVis::Private),
        1 => Ok(WireVis::Public),
        2 => Ok(WireVis::Crate),
        3 => Ok(WireVis::Restricted),
        _ => Err("invalid WireVis code"),
    }
}

fn field_facts_to_u8(facts: WireFieldFacts) -> u8 {
    let shape = match facts.shape {
        WireShape::Nothing => 0,
        WireShape::Scalar => 1,
        WireShape::Plain => 2,
        WireShape::Other => 3,
    };
    shape | (u8::from(facts.may_escape) << 2)
}

fn field_facts_from_u8(code: u8) -> Result<WireFieldFacts, &'static str> {
    if code >= 8 {
        return Err("invalid WireFieldFacts code");
    }
    let shape = match code & 0b11 {
        0 => WireShape::Nothing,
        1 => WireShape::Scalar,
        2 => WireShape::Plain,
        _ => WireShape::Other,
    };
    Ok(WireFieldFacts {
        shape,
        may_escape: (code & 0b100) != 0,
    })
}

fn pack_item_flags(item: &RawItem) -> u16 {
    item.flags.bits() | (vis_to_u16(item.visibility) << 14)
}

fn pack_ref_meta(reference: &RawRef) -> u16 {
    let access = u16::from(access_to_u8(reference.access));
    let result = match reference.result {
        None => 0,
        Some(res) => u16::from(access_to_u8(res)) + 1,
    };
    access | (result << 2) | (u16::from(reference.flags.bits()) << 5)
}

/// Deterministic append-only interner used when serializing [`CrateFacts`].
/// Indices are assigned strictly in order of first appearance, never by map iteration.
#[derive(Default)]
struct WireInterner<'a> {
    str_map: HashMap<&'a str, u32>,
    strings: Vec<&'a str>,
    mod_map: HashMap<&'a [String], u32>,
    modules: Vec<&'a [String]>,
    key_map: HashMap<&'a CanonicalKey, u32>,
    keys: Vec<CompactKeyRef<'a>>,
}

fn intern<T: Eq + Hash + Copy>(
    map: &mut HashMap<T, u32>,
    table: &mut Vec<T>,
    value: T,
    overflow: &'static str,
) -> Result<u32, &'static str> {
    match map.entry(value) {
        Entry::Occupied(entry) => Ok(*entry.get()),
        Entry::Vacant(entry) => {
            let id = u32::try_from(table.len()).map_err(|_| overflow)?;
            table.push(value);
            entry.insert(id);
            Ok(id)
        }
    }
}

impl<'a> WireInterner<'a> {
    fn string(&mut self, value: &'a str) -> Result<u32, &'static str> {
        intern(
            &mut self.str_map,
            &mut self.strings,
            value,
            "string table overflow",
        )
    }

    fn module(&mut self, path: &'a [String]) -> Result<u32, &'static str> {
        intern(
            &mut self.mod_map,
            &mut self.modules,
            path,
            "module table overflow",
        )
    }

    fn key(&mut self, key: &'a CanonicalKey) -> Result<u32, &'static str> {
        match self.key_map.entry(key) {
            Entry::Occupied(entry) => Ok(*entry.get()),
            Entry::Vacant(entry) => {
                let package = intern(
                    &mut self.str_map,
                    &mut self.strings,
                    &key.package,
                    "string table overflow",
                )?;
                let module = intern(
                    &mut self.mod_map,
                    &mut self.modules,
                    &key.module,
                    "module table overflow",
                )?;
                let kind = item_kind_to_u8(key.kind);
                let id = u32::try_from(self.keys.len()).map_err(|_| "key table overflow")?;
                self.keys
                    .push(CompactKeyRef(package, module, kind, &key.name));
                entry.insert(id);
                Ok(id)
            }
        }
    }
}

fn pack_item<'a>(
    interner: &mut WireInterner<'a>,
    item: &'a RawItem,
) -> Result<CompactItemRef<'a>, &'static str> {
    let key_id = interner.key(&item.key)?;
    let owner_override = if item.owner == item.key.module {
        None
    } else {
        Some(interner.module(&item.owner)?)
    };
    let parent_id = item
        .parent
        .as_ref()
        .map(|key| interner.key(key))
        .transpose()?;
    let file_id = item
        .file
        .as_deref()
        .map(|file| interner.string(file))
        .transpose()?;
    let vis_scope = item
        .vis_scope
        .as_deref()
        .map(|scope| interner.module(scope))
        .transpose()?;
    let sig_types = item
        .sig_types
        .iter()
        .map(|key| interner.key(key))
        .collect::<Result<Vec<u32>, _>>()?;
    Ok(CompactItemRef {
        k: key_id,
        o: owner_override,
        p: parent_id,
        f: file_id,
        l: item.line,
        c: item.column,
        fl: pack_item_flags(item),
        fd: item.field.map(field_facts_to_u8),
        ca: item.crate_allow.as_ref(),
        vs: vis_scope,
        cf: &item.cfg_features,
        pa: item.pub_at.map(|pt| (pt.line, pt.column)),
        ex: item
            .extent
            .map(|(start, end)| (start.line, start.column, end.line, end.column)),
        st: sig_types,
    })
}

fn pack_refs<'a>(
    interner: &mut WireInterner<'a>,
    references: &'a References,
) -> Result<Vec<CompactRef>, &'static str> {
    let files = references
        .files
        .iter()
        .map(|file| interner.string(file))
        .collect::<Result<Vec<_>, _>>()?;
    let modules = references
        .modules
        .iter()
        .map(|module| interner.module(module))
        .collect::<Result<Vec<_>, _>>()?;
    let keys = references
        .keys
        .iter()
        .map(|key| interner.key(key))
        .collect::<Result<Vec<_>, _>>()?;
    let at = |table: &[u32], index: u32| {
        entry(table, index)
            .copied()
            .ok_or("reference outside its table")
    };
    references
        .refs
        .iter()
        .map(|reference| {
            Ok(CompactRef(
                at(&files, reference.file)?,
                reference.line,
                reference.column,
                at(&modules, reference.from)?,
                reference.holder.map(|key| at(&keys, key)).transpose()?,
                at(&keys, reference.item)?,
                pack_ref_meta(reference),
            ))
        })
        .collect()
}

fn lookup<'a, T>(table: &'a [T], id: u32, label: &'static str) -> Result<&'a T, String> {
    entry(table, id).ok_or_else(|| format!("invalid {label} index {id}"))
}

fn resolve_keys(
    strings: &[String],
    modules: &[Vec<String>],
    raw_keys: Vec<CompactKey>,
) -> Result<Vec<CanonicalKey>, String> {
    let mut keys = Vec::with_capacity(raw_keys.len());
    for CompactKey(pkg_id, mod_id, kind_code, name) in raw_keys {
        let package = lookup(strings, pkg_id, "string")?.clone();
        let module = lookup(modules, mod_id, "module")?.clone();
        let kind = item_kind_from_u8(kind_code).map_err(str::to_owned)?;
        keys.push(CanonicalKey {
            package,
            module,
            kind,
            name,
        });
    }
    Ok(keys)
}

fn unpack_item(
    item: CompactItem,
    strings: &[String],
    modules: &[Vec<String>],
    keys: &[CanonicalKey],
) -> Result<RawItem, String> {
    let flags = ItemFlags::from_bits(item.fl & 0x3FFF)
        .ok_or_else(|| format!("invalid item flags {}", item.fl))?;
    let visibility = vis_from_u16((item.fl >> 14) & 0b11).map_err(str::to_owned)?;
    let key = lookup(keys, item.k, "key")?.clone();
    let owner = match item.o {
        Some(id) => lookup(modules, id, "module")?.clone(),
        None => key.module.clone(),
    };
    let parent = item
        .p
        .map(|id| lookup(keys, id, "key").cloned())
        .transpose()?;
    let file = item
        .f
        .map(|id| lookup(strings, id, "string").cloned())
        .transpose()?;
    let field = item
        .fd
        .map(|code| field_facts_from_u8(code).map_err(str::to_owned))
        .transpose()?;
    let vis_scope = item
        .vs
        .map(|id| lookup(modules, id, "module").cloned())
        .transpose()?;
    let sig_types = item
        .st
        .into_iter()
        .map(|id| lookup(keys, id, "key").cloned())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(RawItem {
        key,
        owner,
        parent,
        file,
        line: item.l,
        column: item.c,
        flags,
        field,
        crate_allow: item.ca,
        visibility,
        vis_scope,
        cfg_features: item.cf,
        pub_at: item.pa.map(|(line, column)| WirePoint { line, column }),
        extent: item.ex.map(|(sl, sc, el, ec)| {
            (
                WirePoint {
                    line: sl,
                    column: sc,
                },
                WirePoint {
                    line: el,
                    column: ec,
                },
            )
        }),
        sig_types,
    })
}

fn unpack_ref(
    reference: CompactRef,
    strings: &[String],
    modules: &[Vec<String>],
    keys: &[CanonicalKey],
) -> Result<RawRef, String> {
    let CompactRef(file_id, line, column, from_id, holder_id, item_id, meta) = reference;
    let flags = u8::try_from(meta >> 5)
        .ok()
        .and_then(RefFlags::from_bits)
        .ok_or_else(|| format!("invalid reference flags {meta}"))?;
    let access_code = u8::try_from(meta & 0b11).map_err(|_| "invalid access code".to_owned())?;
    let access = access_from_u8(access_code).map_err(str::to_owned)?;
    let result_code =
        u8::try_from((meta >> 2) & 0b111).map_err(|_| "invalid result code".to_owned())?;
    let result = match result_code {
        0 => None,
        1..=4 => Some(access_from_u8(result_code - 1).map_err(str::to_owned)?),
        _ => return Err(format!("invalid reference result code {result_code}")),
    };
    lookup(strings, file_id, "string")?;
    lookup(modules, from_id, "module")?;
    lookup(keys, item_id, "key")?;
    if let Some(id) = holder_id {
        lookup(keys, id, "key")?;
    }
    Ok(RawRef {
        file: file_id,
        line,
        column,
        from: from_id,
        holder: holder_id,
        item: item_id,
        access,
        result,
        flags,
    })
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn key(pkg: &str, module: &[&str], kind: WireItemKind, name: &str) -> CanonicalKey {
        CanonicalKey {
            package: pkg.to_owned(),
            module: module.iter().map(|s| (*s).to_owned()).collect(),
            kind,
            name: name.to_owned(),
        }
    }

    fn base_item(item_key: CanonicalKey, line: u32, column: u32) -> RawItem {
        RawItem {
            owner: item_key.module.clone(),
            key: item_key,
            parent: None,
            file: None,
            line,
            column,
            flags: ItemFlags::EMPTY,
            field: None,
            crate_allow: None,
            visibility: WireVis::Private,
            vis_scope: None,
            cfg_features: Vec::new(),
            pub_at: None,
            extent: None,
            sig_types: Vec::new(),
        }
    }

    fn sample_items(keys: &[CanonicalKey; 6]) -> Vec<RawItem> {
        let [k_type, k_fn, k_field, k_const, k_impl, k_var] = keys;
        let default_item = base_item(k_type.clone(), 10, 5);
        let all_flags = ItemFlags::TRAIT_IMPL
            | ItemFlags::TAKES_SELF
            | ItemFlags::OWN_TEST
            | ItemFlags::EXPORTED
            | ItemFlags::ALLOW_DEAD_CODE
            | ItemFlags::DEAD_CODE_JUSTIFIED
            | ItemFlags::ENTRY_OR_FFI
            | ItemFlags::ASYNC
            | ItemFlags::ASYNC_LIKE
            | ItemFlags::STRINGLY_ERROR
            | ItemFlags::FROM_MACRO
            | ItemFlags::CLI_DTO
            | ItemFlags::DOC_HIDDEN;
        let all_flags_item = RawItem {
            parent: Some(k_type.clone()),
            file: Some("src/net/http.rs".to_owned()),
            flags: all_flags,
            field: Some(WireFieldFacts {
                shape: WireShape::Scalar,
                may_escape: true,
            }),
            crate_allow: Some(RawCrateAllow {
                file: Some("src/lib.rs".to_owned()),
                line: 1,
                column: 1,
                lint: "dead_code".to_owned(),
            }),
            visibility: WireVis::Restricted,
            vis_scope: Some(vec!["net".to_owned()]),
            cfg_features: vec!["tls".to_owned()],
            pub_at: Some(WirePoint {
                line: 42,
                column: 5,
            }),
            extent: Some((
                WirePoint {
                    line: 42,
                    column: 5,
                },
                WirePoint {
                    line: 60,
                    column: 6,
                },
            )),
            sig_types: vec![k_type.clone(), k_const.clone()],
            ..base_item(k_fn.clone(), 42, 9)
        };
        let override_item = RawItem {
            owner: vec!["other".to_owned()],
            parent: Some(k_type.clone()),
            file: Some("src/net/http.rs".to_owned()),
            flags: ItemFlags::EXPORTED,
            field: Some(WireFieldFacts {
                shape: WireShape::Nothing,
                may_escape: false,
            }),
            visibility: WireVis::Public,
            ..base_item(k_field.clone(), 12, 5)
        };
        let crate_vis_item = RawItem {
            file: Some("src/net/mod.rs".to_owned()),
            field: Some(WireFieldFacts {
                shape: WireShape::Plain,
                may_escape: true,
            }),
            visibility: WireVis::Crate,
            ..base_item(k_impl.clone(), 3, 1)
        };
        let other_shape_item = RawItem {
            field: Some(WireFieldFacts {
                shape: WireShape::Other,
                may_escape: false,
            }),
            ..base_item(k_var.clone(), 7, 5)
        };
        vec![
            default_item,
            all_flags_item,
            override_item,
            crate_vis_item,
            other_shape_item,
        ]
    }

    fn sample_refs(keys: &[CanonicalKey; 6]) -> References {
        let [k_type, k_fn, k_field, k_const, k_impl, k_var] = [0, 1, 2, 3, 4, 5];
        let refs = vec![
            RawRef {
                file: 0,
                line: 45,
                column: 12,
                from: 0,
                holder: Some(k_fn),
                item: k_field,
                access: WireAccess::CopyOrRead,
                result: None,
                flags: RefFlags::EMPTY,
            },
            RawRef {
                file: 0,
                line: 46,
                column: 12,
                from: 0,
                holder: None,
                item: k_const,
                access: WireAccess::SharedBorrow,
                result: Some(WireAccess::CopyOrRead),
                flags: RefFlags::TEST,
            },
            RawRef {
                file: 0,
                line: 47,
                column: 12,
                from: 0,
                holder: Some(k_fn),
                item: k_fn,
                access: WireAccess::MethodCall,
                result: Some(WireAccess::SharedBorrow),
                flags: RefFlags::OFFLOADED | RefFlags::FOREIGN_MACRO,
            },
            RawRef {
                file: 0,
                line: 48,
                column: 12,
                from: 0,
                holder: Some(k_fn),
                item: k_type,
                access: WireAccess::Work,
                result: Some(WireAccess::MethodCall),
                flags: RefFlags::TEST
                    | RefFlags::OFFLOADED
                    | RefFlags::FOREIGN_MACRO
                    | RefFlags::DEBUG_ONLY
                    | RefFlags::IN_ASYNC,
            },
            RawRef {
                file: 1,
                line: 9,
                column: 4,
                from: 1,
                holder: Some(k_impl),
                item: k_var,
                access: WireAccess::Work,
                result: Some(WireAccess::Work),
                flags: RefFlags::DEBUG_ONLY,
            },
        ];
        References {
            files: vec!["src/net/http.rs".to_owned(), "src/net/mod.rs".to_owned()],
            modules: vec![
                vec!["net".to_owned(), "http".to_owned()],
                vec!["net".to_owned()],
            ],
            keys: keys.to_vec(),
            refs,
        }
    }

    /// The references with what their indices name: a round trip may number the tables anew.
    fn named(references: &References) -> Vec<impl PartialEq + std::fmt::Debug + use<'_>> {
        references
            .refs
            .iter()
            .map(|raw| {
                (
                    (references.file(raw), raw.line, raw.column),
                    references.module(raw),
                    raw.holder.map(|holder| entry(&references.keys, holder)),
                    references.item(raw),
                    (raw.access, raw.result, raw.flags),
                )
            })
            .collect()
    }

    #[test]
    fn compact_crate_facts_round_trip_and_determinism() {
        let keys = [
            key("app", &["net", "http"], WireItemKind::Type, "Client"),
            key(
                "app",
                &["net", "http"],
                WireItemKind::Function,
                "Client::get",
            ),
            key("app", &["net", "http"], WireItemKind::Field, "Client::url"),
            key("dep", &[], WireItemKind::Constant, "LIMIT"),
            key("app", &["net"], WireItemKind::Impl, "impl Client"),
            key("app", &["net"], WireItemKind::Variant, "State::Ready"),
        ];
        let original = CrateFacts {
            wire_version: WIRE_VERSION,
            package: "app".to_owned(),
            target_src: "src/lib.rs".to_owned(),
            role: Some(Role::Test),
            target_kind: TargetKind::Bin,
            is_test_harness: true,
            items: sample_items(&keys),
            references: sample_refs(&keys),
            derive_used: vec![keys[0].clone(), keys[3].clone()],
            dispatches: vec![RawDispatch {
                holder: keys[1].clone(),
                callee: keys[0].clone(),
            }],
            json_accesses: vec![RawJsonAccess {
                file: "src/net/http.rs".to_owned(),
                line: 50,
                column: 9,
                end: (50, 29),
                module: vec!["net".to_owned(), "http".to_owned()],
                holder: Some(keys[1].clone()),
                keys: vec!["data".to_owned(), "user".to_owned()],
                code: "v[\"data\"][\"user\"]".to_owned(),
                cfg_features: Vec::new(),
            }],
            ..CrateFacts::default()
        };

        let bytes1 = serde_json::to_vec(&original).unwrap();
        let bytes2 = serde_json::to_vec(&original).unwrap();
        assert_eq!(bytes1, bytes2, "wire serialization must be deterministic");

        let json = std::str::from_utf8(&bytes1).unwrap();
        assert!(json.contains(&format!("\"wire_version\":{WIRE_VERSION}")));
        assert!(
            !json.contains("\"forwarders\""),
            "empty vecs must be omitted"
        );

        let decoded: CrateFacts = serde_json::from_slice(&bytes1).unwrap();
        assert_eq!(decoded.wire_version, original.wire_version);
        assert_eq!(decoded.package, original.package);
        assert_eq!(decoded.target_src, original.target_src);
        assert_eq!(decoded.role, original.role);
        assert_eq!(decoded.target_kind, original.target_kind);
        assert_eq!(decoded.is_test_harness, original.is_test_harness);
        assert_eq!(decoded.derive_used, original.derive_used);
        assert_eq!(decoded.dispatches.len(), original.dispatches.len());
        assert_eq!(decoded.dispatches[0].holder, original.dispatches[0].holder);
        assert_eq!(decoded.dispatches[0].callee, original.dispatches[0].callee);

        assert_eq!(decoded.items, original.items);
        assert_eq!(named(&decoded.references), named(&original.references));
        assert_eq!(decoded.json_accesses, original.json_accesses);
    }

    #[test]
    fn compact_crate_facts_stale_and_invalid_inputs() {
        let stale = CrateFacts {
            wire_version: 0,
            package: "app".to_owned(),
            target_src: "src/lib.rs".to_owned(),
            ..CrateFacts::default()
        };
        let bytes = serde_json::to_vec(&stale).unwrap();
        let decoded: CrateFacts = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.wire_version, 0);
        assert_eq!(decoded.items, Vec::<RawItem>::new());
        assert_eq!(decoded.references, References::default());

        let bad_index = r#"{"wire_version":51,"references":[[99,1,1,0,null,0,0]]}"#;
        serde_json::from_str::<CrateFacts>(bad_index).unwrap_err();

        let bad_flags = r#"{"wire_version":51,"str_tbl":["a"],"mod_tbl":[[]],"key_tbl":[[0,0,0,"T"]],"items":[{"k":0,"l":1,"c":1,"fl":65535}]}"#;
        serde_json::from_str::<CrateFacts>(bad_flags).unwrap_err();
    }
}
