//! `inert-config-field`: a field that a derived `Deserialize` or clap parser fills in from user
//! input, and that nothing but derived impls reads.

use std::collections::{BTreeSet, HashMap};

use super::report::{key_path, leaf_name, legit};
use super::{Diagnostic, Lint, Location};
use crate::facts::Program;
use crate::wire::{CanonicalKey, ConfigFieldFlags, ConfigSource};

pub fn check(program: &Program) -> Vec<Diagnostic> {
    let generated: BTreeSet<&str> = program
        .files
        .iter()
        .filter(|file| file.generated)
        .map(|file| file.path.as_str())
        .collect();
    let nesting = build_nesting(program);
    let loaded = reached(&nesting, configs(program));
    let written = reached(&nesting, outputs(program, &nesting));
    let serialized = reached(
        &nesting,
        program
            .config_uses
            .iter()
            .filter(|config_use| config_use.output)
            .map(|config_use| &config_use.owner)
            .collect(),
    );
    let mut diagnostics = Vec::new();
    for config in &program.config_fields {
        let raw = &config.raw;
        if !loaded.contains(&raw.owner)
            || written.contains(&raw.owner)
            || (serialized.contains(&raw.owner)
                && raw.flags.contains(ConfigFieldFlags::INITIALIZED))
            || raw.flags.intersects(
                ConfigFieldFlags::SKIPPED | ConfigFieldFlags::FLATTEN | ConfigFieldFlags::JUSTIFIED,
            )
            || config.public_api
        {
            continue;
        }
        let reads = program.field_reads.get(&raw.field);
        if reads.is_some_and(|reads| reads.production.is_some()) {
            continue;
        }
        let Some(file) = raw.file.clone() else {
            continue;
        };
        if generated.contains(file.as_str()) {
            continue;
        }
        let (source, verb, derived, inputs) = match raw.source {
            ConfigSource::Deserialize => (
                "`Deserialize`",
                "deserializes",
                "Deserialize",
                "older config files keep loading",
            ),
            ConfigSource::Clap => (
                "clap",
                "parses",
                "Parser",
                "older command lines keep working",
            ),
        };
        let field = format!("{}::{}", raw.owner_name, leaf_name(&raw.field.name));
        let mut evidence = vec![format!(
            "production code {verb} `{}`, but nothing outside derived impls (`{derived}`, `Debug`, `Clone`, ...) reads `{field}`",
            raw.owner_name,
        )];
        if let Some((file_id, line, column)) = reads.and_then(|reads| reads.test)
            && let Some(file) = program.file(file_id)
        {
            evidence.push(format!(
                "read only by tests, at {}:{line}:{column}",
                file.path
            ));
        }
        diagnostics.push(Diagnostic {
            edits: Vec::new(),
            declarations: Vec::new(),
            lint: Lint::InertConfigField,
            key: key_path(&raw.field),
            message: format!(
                "config field `{field}` is accepted through {source} but read only by derived impls"
            ),
            location: Some(Location::at(file, raw.line, raw.column)),
            evidence,
            fix: format!(
                "read `{field}` where the setting should take effect, or delete the field and its documentation"
            ),
            legit_if: legit(
                Lint::InertConfigField,
                &format!("`{field}` is accepted only so that {inputs}"),
            ),
        });
    }
    diagnostics
}

/// Configuration types that production code loads: clap parsers, types deserialized through
/// a configuration crate, and deserialized types named like configuration. A `Deserialize`
/// type read through `serde_json` or an HTTP client is usually a protocol message, whose unread
/// fields document the format rather than offer a setting.
fn configs(program: &Program) -> BTreeSet<&CanonicalKey> {
    let clap: BTreeSet<&CanonicalKey> = program
        .config_fields
        .iter()
        .filter(|config| config.raw.source == ConfigSource::Clap)
        .map(|config| &config.raw.owner)
        .collect();
    program
        .config_uses
        .iter()
        .filter(|config_use| {
            !config_use.output
                && (config_use.config_crate
                    || clap.contains(&config_use.owner)
                    || named_like_config(&config_use.owner.name))
        })
        .map(|config_use| &config_use.owner)
        .collect()
}

/// Types that production code serializes and never deserializes, such as a status report. A
/// type it also deserializes makes a round trip (settings loaded from a store and saved back,
/// a loaded config printed back): writing a field out again does not make it take effect.
fn outputs<'a>(
    program: &'a Program,
    nesting: &HashMap<&'a CanonicalKey, Vec<&'a CanonicalKey>>,
) -> BTreeSet<&'a CanonicalKey> {
    let deserialized = reached(
        nesting,
        program
            .config_uses
            .iter()
            .filter(|config_use| !config_use.output)
            .map(|config_use| &config_use.owner)
            .collect(),
    );
    program
        .config_uses
        .iter()
        .filter(|config_use| config_use.output && !deserialized.contains(&config_use.owner))
        .map(|config_use| &config_use.owner)
        .collect()
}

fn named_like_config(name: &str) -> bool {
    const SUFFIXES: [&str; 13] = [
        "Args",
        "Arguments",
        "Cli",
        "Conf",
        "Config",
        "Configuration",
        "Options",
        "Opts",
        "Params",
        "Parameters",
        "Preferences",
        "Prefs",
        "Settings",
    ];
    SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

fn build_nesting(program: &Program) -> HashMap<&CanonicalKey, Vec<&CanonicalKey>> {
    let mut nesting: HashMap<&CanonicalKey, Vec<&CanonicalKey>> = HashMap::new();
    for config in &program.config_fields {
        if !config.raw.flags.contains(ConfigFieldFlags::SKIPPED) && !config.raw.nested.is_empty() {
            nesting
                .entry(&config.raw.owner)
                .or_default()
                .extend(config.raw.nested.iter());
        }
    }
    nesting
}

/// `reached` and every config type nested in the fields of one reached.
fn reached<'a>(
    nesting: &HashMap<&'a CanonicalKey, Vec<&'a CanonicalKey>>,
    mut reached: BTreeSet<&'a CanonicalKey>,
) -> BTreeSet<&'a CanonicalKey> {
    let mut stack: Vec<&'a CanonicalKey> = reached.iter().copied().collect();
    while let Some(owner) = stack.pop() {
        for &nested in nesting.get(owner).into_iter().flatten() {
            if reached.insert(nested) {
                stack.push(nested);
            }
        }
    }
    reached
}
