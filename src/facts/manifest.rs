use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::load::{Dependencies, LoadedWorkspace, WorkspacePackages};
use crate::diagnostic::Error;
use crate::models::normalize_crate_name;
use crate::wire::{CrateFacts, TargetKind, WIRE_VERSION};

const VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FactsManifest {
    version: u32,
    #[serde(default)]
    workspace_root: Option<String>,
    facts: Vec<String>,
    #[serde(default)]
    workspace: WorkspaceMetadata,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WorkspaceMetadata {
    publishable_packages: BTreeSet<String>,
    registry_packages: BTreeSet<String>,
    dev_only_packages: BTreeSet<String>,
    build_only_packages: BTreeSet<String>,
    has_binary_target: Option<bool>,
    uncompiled_bin_packages: BTreeSet<String>,
    workspace_deps: BTreeMap<String, BTreeSet<String>>,
    dev_only_features: BTreeMap<String, BTreeSet<String>>,
}

pub(super) struct ManifestLocated {
    pub(super) workspace_root: PathBuf,
    manifest_dir: PathBuf,
    manifest: FactsManifest,
}

pub(super) fn locate(manifest_path: &Path, fallback_root: &Path) -> Result<ManifestLocated, Error> {
    let bytes = fs::read(manifest_path).map_err(|e| {
        Error::io(
            format!(
                "failed to read facts manifest `{}`",
                manifest_path.display()
            ),
            e,
        )
    })?;
    let manifest: FactsManifest = serde_json::from_slice(&bytes).map_err(|e| {
        Error::json(
            format!(
                "failed to parse facts manifest `{}`",
                manifest_path.display()
            ),
            e,
        )
    })?;
    if manifest.version != VERSION {
        return Err(Error::config(format!(
            "unsupported facts manifest version {} in `{}` (expected {VERSION})",
            manifest.version,
            manifest_path.display()
        )));
    }
    if manifest.facts.is_empty() {
        return Err(Error::config(format!(
            "facts manifest `{}` lists no facts files",
            manifest_path.display()
        )));
    }
    let abs_manifest = std::path::absolute(manifest_path)
        .map_err(|e| Error::io(format!("`{}`", manifest_path.display()), e))?;
    let manifest_dir = abs_manifest
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);

    let root_candidate = match &manifest.workspace_root {
        Some(raw) if !raw.is_empty() => manifest_dir.join(raw),
        _ => fallback_root.to_path_buf(),
    };
    let workspace_root = crate::wire::canonicalize(&root_candidate)
        .map_err(|e| Error::io(format!("`{}`", root_candidate.display()), e))?;

    Ok(ManifestLocated {
        workspace_root,
        manifest_dir,
        manifest,
    })
}

pub(super) fn load(located: ManifestLocated) -> Result<LoadedWorkspace, Error> {
    let ManifestLocated {
        workspace_root,
        manifest_dir,
        manifest,
    } = located;
    let paths: Vec<PathBuf> = manifest
        .facts
        .iter()
        .map(|raw| resolve_facts_path(raw, &manifest_dir, &workspace_root))
        .collect();
    let crates: Vec<CrateFacts> = crate::parallel_map(&paths, |path| read_facts_file(path))
        .into_iter()
        .collect::<Result<_, _>>()?;
    let packages = build_workspace_packages(manifest.workspace, &crates);

    Ok(LoadedWorkspace {
        crates,
        failure: None,
        packages,
    })
}

fn resolve_facts_path(raw: &str, manifest_dir: &Path, workspace_root: &Path) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let from_manifest = manifest_dir.join(path);
    if from_manifest.is_file() {
        return from_manifest;
    }
    workspace_root.join(path)
}

fn read_facts_file(path: &Path) -> Result<CrateFacts, Error> {
    let bytes = fs::read(path)
        .map_err(|e| Error::io(format!("failed to read facts file `{}`", path.display()), e))?;
    let facts: CrateFacts = serde_json::from_slice(&bytes).map_err(|e| {
        Error::json(
            format!("failed to parse facts file `{}`", path.display()),
            e,
        )
    })?;
    if facts.wire_version != WIRE_VERSION {
        return Err(Error::config(format!(
            "facts file `{}` has wire version {}, expected {WIRE_VERSION} (re-extract with matching `korsai-driver`)",
            path.display(),
            facts.wire_version
        )));
    }
    Ok(facts)
}

fn build_workspace_packages(meta: WorkspaceMetadata, crates: &[CrateFacts]) -> WorkspacePackages {
    let normalize_set = |set: BTreeSet<String>| -> BTreeSet<String> {
        set.into_iter()
            .map(|name| normalize_crate_name(&name))
            .collect()
    };
    let registry_packages = normalize_set(meta.registry_packages);
    let mut publishable_packages = normalize_set(meta.publishable_packages);
    publishable_packages.extend(registry_packages.iter().cloned());
    let dev_only_packages = normalize_set(meta.dev_only_packages);
    let build_only_packages = normalize_set(meta.build_only_packages);
    let uncompiled_bin_packages = normalize_set(meta.uncompiled_bin_packages);
    let has_binary_target = meta.has_binary_target.unwrap_or_else(|| {
        crates
            .iter()
            .any(|k| k.target_kind == TargetKind::Bin && k.is_production_unit())
    });
    let mut workspace_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (pkg, deps) in meta.workspace_deps {
        workspace_deps
            .entry(normalize_crate_name(&pkg))
            .or_default()
            .extend(deps.into_iter().map(|dep| normalize_crate_name(&dep)));
    }
    let mut dev_only_features: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (pkg, features) in meta.dev_only_features {
        dev_only_features
            .entry(normalize_crate_name(&pkg))
            .or_default()
            .extend(features);
    }
    WorkspacePackages {
        publishable_packages,
        registry_packages,
        dev_only_packages,
        build_only_packages,
        has_binary_target,
        uncompiled_bin_packages,
        dependencies: Dependencies {
            workspace_deps,
            dev_only_features,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::{VERSION, load, locate};
    use crate::wire::WIRE_VERSION;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("korsai-manifest-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rejects_wrong_manifest_version_and_empty_facts() {
        let dir = scratch("version");
        let bad_ver = dir.join("bad_ver.json");
        fs::write(
            &bad_ver,
            serde_json::to_vec(&json!({ "version": VERSION + 1, "facts": ["a.json"] })).unwrap(),
        )
        .unwrap();
        let err = locate(&bad_ver, &dir).err().unwrap();
        assert!(
            err.to_string()
                .contains("unsupported facts manifest version"),
            "{err}"
        );

        let empty = dir.join("empty.json");
        fs::write(
            &empty,
            serde_json::to_vec(&json!({ "version": VERSION, "facts": [] })).unwrap(),
        )
        .unwrap();
        let err = locate(&empty, &dir).err().unwrap();
        assert!(err.to_string().contains("lists no facts files"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_mismatched_wire_version_in_facts_file() {
        let dir = scratch("wire");
        let facts = dir.join("unit.korsai.json");
        let raw = crate::wire::CrateFacts {
            wire_version: WIRE_VERSION + 1,
            package: "app".to_owned(),
            ..crate::wire::CrateFacts::default()
        };
        fs::write(&facts, serde_json::to_vec(&raw).unwrap()).unwrap();
        let manifest = dir.join("manifest.json");
        fs::write(
            &manifest,
            serde_json::to_vec(&json!({
                "version": VERSION,
                "facts": ["unit.korsai.json"]
            }))
            .unwrap(),
        )
        .unwrap();

        let located = locate(&manifest, &dir).unwrap();
        let err = load(located).err().unwrap();
        assert!(err.to_string().contains("wire version"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
