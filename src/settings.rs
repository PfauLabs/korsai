//! The settings in the `[workspace.metadata.korsai]` table of the root `Cargo.toml` (or in
//! korsai.toml, which older workspaces still have), and the rule selection that the command
//! line and they make together.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::config::Configuration;
use crate::diagnostic::{Error, Lint};
use crate::facts::{TARGET_DIR, WorkspaceMember};
use crate::models::normalize_crate_name;
use crate::models::schema::{InlineModels, ModelsConfig};
use crate::rules::{Profile, RULES, parse_profile, parse_rule};

const FILE_NAME: &str = "korsai.toml";

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct File {
    profile: Option<Names>,
    only: Option<Vec<String>>,
    #[serde(default)]
    ignore: Vec<String>,
    #[serde(default)]
    exclude_paths: Vec<String>,
    #[serde(default)]
    exclude_packages: Vec<String>,
    #[serde(default)]
    generated: Vec<String>,
    /// Report findings in the workspace's `xtask` package too.
    #[serde(default)]
    include_xtask: bool,
    #[serde(default)]
    rules: BTreeMap<String, toml::Table>,
    /// Either a list of external model TOML paths (`models = ["a.toml"]`) or an inline
    /// `[models]` table with project-local rules (and optional `files = [...]`).
    models: Option<toml::Value>,
    /// Built-in crate model names to disable (`disable_models = ["hmac"]`).
    #[serde(default)]
    disable_models: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Names {
    One(String),
    Many(Vec<String>),
}

impl Names {
    fn list(&self) -> &[String] {
        match self {
            Self::One(name) => std::slice::from_ref(name),
            Self::Many(names) => names,
        }
    }
}

/// Options of the rules that have any, read from their `[rules.<name>]` table.
#[derive(Debug, Default)]
pub struct RuleOptions {
    pub panic_reachable_from_pub: PanicReachableOptions,
    pub single_impl_trait: SingleImplTraitOptions,
    pub shim_reexport: ShimReexportOptions,
    pub long_file: LongFileOptions,
    pub wide_directory: WideDirectoryOptions,
    pub wide_file: WideFileOptions,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PanicReachableOptions {
    /// Specific panic constructs allowed by project policy
    /// (`expect`, `poisoned`, `assert`, `unreachable`, `panic`, `indexing`).
    pub allow: Vec<AllowPanic>,
    /// Error type paths whose `Result::unwrap` / `Result::expect` sites are ignored
    /// (for example `["std::sync::PoisonError"]`).
    pub ignore_error_types: Vec<String>,
}

/// A panic construct accepted by `[rules.panic-reachable-from-pub].allow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AllowPanic {
    /// `.expect("...")` and `.expect_err("...")` with a non-empty reason.
    Expect,
    /// `Mutex::lock`, `RwLock::read`, and `RwLock::write` poisoning unwraps/expects.
    Poisoned,
    /// `assert!`, `assert_eq!`, and `assert_ne!`.
    Assert,
    /// `unreachable!` (does not allow `todo!`, `unimplemented!`, or `panic!`).
    Unreachable,
    /// Explicit `panic!` (does not allow `todo!` or `unimplemented!`).
    Panic,
    /// Indexing (`a[i]`, `&s[a..b]`, `map[&k]`).
    Indexing,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShimReexportOptions {
    /// Packages that gather the API of their dependencies on purpose; their re-exports are
    /// not reported.
    pub facades: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LongFileOptions {
    /// The most lines a file can have without a finding.
    pub max_lines: usize,
    /// Lines with nothing but whitespace do not count.
    pub skip_blank_lines: bool,
    /// Lines with nothing but comments do not count. Doc comments never do.
    pub skip_comments: bool,
}

impl Default for LongFileOptions {
    fn default() -> Self {
        Self {
            max_lines: 2_000,
            skip_blank_lines: false,
            skip_comments: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WideDirectoryOptions {
    /// The most files and subdirectories a directory can hold without a finding.
    pub max_entries: usize,
}

impl Default for WideDirectoryOptions {
    fn default() -> Self {
        Self { max_entries: 15 }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WideFileOptions {
    /// The most items a file can define for the code outside it without a finding.
    pub max_items: usize,
}

impl Default for WideFileOptions {
    fn default() -> Self {
        Self { max_items: 15 }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SingleImplTraitOptions {
    /// A test double counts as a second implementation that justifies the trait.
    pub count_test_impls: bool,
    /// Where a `Self` type must be defined for its implementation to count.
    pub self_scope: SelfScope,
}

impl Default for SingleImplTraitOptions {
    fn default() -> Self {
        Self {
            count_test_impls: true,
            self_scope: SelfScope::default(),
        }
    }
}

/// The types whose implementations of a trait the rule counts; an implementation for any
/// other type exempts the trait as an extension trait.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelfScope {
    /// Types of the crate that defines the trait.
    #[default]
    TraitCrate,
    /// Types of any workspace crate.
    Workspace,
}

/// The keys of a `[rules.<name>]` table for a rule without options.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoOptions {}

/// A pre-split glob pattern for path matching (`*` and `?` within a segment, `**` across segments).
#[derive(Debug)]
struct GlobPattern {
    segments: Vec<String>,
}

impl GlobPattern {
    fn new(pattern: &str) -> Self {
        Self {
            segments: pattern
                .trim_matches('/')
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Whether `path` or one of its ancestor directories matches this pattern.
    fn matches(&self, path: &str) -> bool {
        let path: Vec<&str> = path.split('/').collect();
        (1..=path.len()).any(|end| {
            path.get(..end)
                .is_some_and(|ancestor| match_segments(&self.segments, ancestor))
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct MemberFile {
    exclude: bool,
    ignore: Vec<String>,
    exclude_paths: Vec<String>,
    generated: Vec<String>,
    rules: BTreeMap<String, MemberRuleFile>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct MemberRuleFile {
    enabled: Option<bool>,
    exclude_paths: Vec<String>,
}

#[derive(Debug, Default)]
struct RuleScope {
    exclude_paths: Vec<GlobPattern>,
    exclude_packages: BTreeSet<String>,
}

#[derive(Debug)]
struct ParsedRules {
    switches: Vec<(Lint, bool)>,
    /// Rules with options of their own set, which turns on one that is off by default.
    configured: BTreeSet<Lint>,
    options: RuleOptions,
    scopes: BTreeMap<Lint, RuleScope>,
}

/// What to run and what to drop, resolved from the command line and the settings.
pub struct Settings {
    selected: BTreeSet<Lint>,
    options: RuleOptions,
    models: ModelsConfig,
    exclude_paths: Vec<GlobPattern>,
    exclude_packages: BTreeSet<String>,
    rule_scopes: BTreeMap<Lint, RuleScope>,
    generated: Vec<GlobPattern>,
}

impl Settings {
    /// Reads the settings of the workspace (and any member `[package.metadata.korsai]` tables),
    /// if it has any, under `configuration`.
    /// `workspace` is Cargo's workspace root (`cargo metadata`); findings under `xtask`, the
    /// directory of the workspace's `xtask` package, are dropped like those under
    /// `exclude_paths` unless the settings set `include_xtask`.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or malformed korsai.toml or `Cargo.toml`,
    /// settings in multiple root locations, an unknown key, rule or profile in them, or
    /// `profile` and `only` set together.
    pub fn load(
        configuration: &Configuration,
        workspace: &Path,
        members: &[WorkspaceMember],
    ) -> Result<Self, Error> {
        let (file, source) = read(workspace)?;
        let ParsedRules {
            switches,
            configured,
            options,
            scopes: mut rule_scopes,
        } = rule_tables(file.rules).map_err(|error| prefix_source(&source, error))?;
        let mut models = parse_models(file.models, &file.disable_models)
            .map_err(|error| prefix_source(&source, error))?;
        // An earlier state of the workspace is checked with the model files of today.
        for file in models.files.iter_mut().chain(&mut models.inline.files) {
            *file = workspace.join(&*file).to_string_lossy().into_owned();
        }
        let selected = select(
            configuration,
            file.only.as_deref(),
            file.profile.as_ref(),
            &file.ignore,
            &switches,
            &configured,
        )
        .map_err(|error| prefix_source(&source, error))?;
        let xtask = members
            .iter()
            .find(|member| member.name == "xtask" && !member.dir.is_empty())
            .map(|member| member.dir.clone());
        let mut exclude_paths: Vec<GlobPattern> = file
            .exclude_paths
            .into_iter()
            .chain(xtask.filter(|_| !file.include_xtask))
            .map(|pattern| GlobPattern::new(&pattern))
            .collect();
        let mut exclude_packages: BTreeSet<String> = file
            .exclude_packages
            .into_iter()
            .map(|name| normalize_crate_name(&name))
            .collect();
        let mut generated: Vec<GlobPattern> = file
            .generated
            .into_iter()
            .map(|pattern| GlobPattern::new(&pattern))
            .collect();
        load_member_settings(
            workspace,
            members,
            &mut exclude_paths,
            &mut exclude_packages,
            &mut rule_scopes,
            &mut generated,
        )?;
        Ok(Self {
            selected,
            options,
            models,
            exclude_paths,
            exclude_packages,
            rule_scopes,
            generated,
        })
    }

    #[must_use]
    pub fn selected(&self) -> &BTreeSet<Lint> {
        &self.selected
    }

    #[must_use]
    pub fn options(&self) -> &RuleOptions {
        &self.options
    }

    /// Every setting that the rules read, as text that is equal only for equal settings.
    #[must_use]
    pub fn judged_by(&self) -> String {
        format!("{:?}", (&self.selected, &self.options, &self.generated))
    }

    #[must_use]
    pub fn models(&self) -> &ModelsConfig {
        &self.models
    }

    fn excluded(&self, file: &str, package: Option<&str>) -> bool {
        package.is_some_and(|pkg| self.exclude_packages.contains(pkg))
            || self
                .exclude_paths
                .iter()
                .any(|pattern| pattern.matches(file))
    }

    /// Files the settings call generated, and build script output under korsai's target
    /// directory (`include!(concat!(env!("OUT_DIR"), ..))`), which no one edits by hand.
    #[must_use]
    pub fn generated(&self, file: &str) -> bool {
        Path::new(file).starts_with(TARGET_DIR)
            || self.generated.iter().any(|pattern| pattern.matches(file))
    }

    /// Code that no finding is about: excluded paths, excluded packages and generated files.
    #[must_use]
    pub fn out_of_scope(&self, file: &str, package: Option<&str>) -> bool {
        self.excluded(file, package) || self.generated(file)
    }

    /// Whether `lint` is disabled for `file` / `package` by per-rule or member-crate config.
    #[must_use]
    pub fn rule_excluded(&self, lint: Lint, file: &str, package: Option<&str>) -> bool {
        let Some(scope) = self.rule_scopes.get(&lint) else {
            return false;
        };
        package.is_some_and(|pkg| scope.exclude_packages.contains(pkg))
            || scope
                .exclude_paths
                .iter()
                .any(|pattern| pattern.matches(file))
    }
}

fn prefix_source(source: &str, error: Error) -> Error {
    match error {
        Error::Config(message) => Error::config(format!("{source}: {message}")),
        Error::Toml {
            source_name,
            source: err,
        } => Error::toml(format!("{source}: {source_name}"), err),
        other => other,
    }
}

/// The settings of the workspace and where they come from: the `[workspace.metadata.korsai]`
/// (or `[package.metadata.korsai]`) table of the root `Cargo.toml`, or korsai.toml, read for
/// the workspaces that adopted korsai before the table. Neither is the default settings; more
/// than one is an error.
fn read(workspace: &Path) -> Result<(File, String), Error> {
    let path = workspace.join(FILE_NAME);
    let own = text(&path)?
        .map(|text| {
            toml::from_str::<File>(&text)
                .map_err(|error| Error::toml(path.display().to_string(), error))
        })
        .transpose()?;
    let manifest = workspace.join("Cargo.toml");
    let mut table = match text(&manifest)? {
        Some(text) => toml::from_str::<toml::Table>(&text)
            .map_err(|error| Error::toml(manifest.display().to_string(), error))?,
        None => toml::Table::new(),
    };
    let take_section = |table: &mut toml::Table, owner: &str| -> Option<(String, toml::Value)> {
        let value = table
            .get_mut(owner)?
            .as_table_mut()?
            .get_mut("metadata")?
            .as_table_mut()?
            .remove("korsai")?;
        Some((
            format!("{} [{owner}.metadata.korsai]", manifest.display()),
            value,
        ))
    };
    let workspace_section = take_section(&mut table, "workspace");
    let package_section = take_section(&mut table, "package");
    let section = match (workspace_section, package_section) {
        (Some((ws_source, _)), Some((pkg_source, _))) => {
            return Err(Error::config(format!(
                "korsai settings are in both {ws_source} and {pkg_source}: keep one"
            )));
        }
        (Some(ws), None) => Some(ws),
        (None, Some(pkg)) => Some(pkg),
        (None, None) => None,
    };
    match (own, section) {
        (Some(_), Some((source, _))) => Err(Error::config(format!(
            "korsai settings are in both {} and {source}: keep one",
            path.display()
        ))),
        (Some(file), None) => Ok((file, path.display().to_string())),
        (None, Some((source, value))) => {
            let file = value
                .try_into::<File>()
                .map_err(|error| Error::toml(source.clone(), error))?;
            Ok((file, source))
        }
        (None, None) => Ok((File::default(), path.display().to_string())),
    }
}

/// The text of the file at `path`, or `None` when there is none.
fn text(path: &Path) -> Result<Option<String>, Error> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(format!("cannot read {}", path.display()), error)),
    }
}

/// Reads `[package.metadata.korsai]` from each non-root workspace member's `Cargo.toml`.
fn load_member_settings(
    workspace: &Path,
    members: &[WorkspaceMember],
    exclude_paths: &mut Vec<GlobPattern>,
    exclude_packages: &mut BTreeSet<String>,
    rule_scopes: &mut BTreeMap<Lint, RuleScope>,
    generated: &mut Vec<GlobPattern>,
) -> Result<(), Error> {
    for member in members {
        if member.dir.is_empty() {
            continue;
        }
        let manifest = workspace.join(&member.dir).join("Cargo.toml");
        let Some(raw) = text(&manifest)? else {
            continue;
        };
        let mut table: toml::Table = toml::from_str(&raw)
            .map_err(|error| Error::toml(manifest.display().to_string(), error))?;
        let Some(value) = table
            .get_mut("package")
            .and_then(toml::Value::as_table_mut)
            .and_then(|pkg| pkg.get_mut("metadata"))
            .and_then(toml::Value::as_table_mut)
            .and_then(|meta| meta.remove("korsai"))
        else {
            continue;
        };
        let source = format!("{} [package.metadata.korsai]", manifest.display());
        let member_file: MemberFile = value
            .try_into()
            .map_err(|error| Error::toml(source.clone(), error))?;
        let pkg = normalize_crate_name(&member.name);
        if member_file.exclude {
            exclude_packages.insert(pkg.clone());
        }
        for rule_name in &member_file.ignore {
            let lint = parse_rule(rule_name).map_err(|error| prefix_source(&source, error))?;
            rule_scopes
                .entry(lint)
                .or_default()
                .exclude_packages
                .insert(pkg.clone());
        }
        for pattern in &member_file.exclude_paths {
            exclude_paths.push(GlobPattern::new(&join_member_pattern(&member.dir, pattern)));
        }
        for pattern in &member_file.generated {
            generated.push(GlobPattern::new(&join_member_pattern(&member.dir, pattern)));
        }
        for (rule_name, rule_cfg) in member_file.rules {
            let section = format!("{source}.rules.{rule_name}");
            let lint = parse_rule(&rule_name).map_err(|error| prefix_source(&section, error))?;
            let scope = rule_scopes.entry(lint).or_default();
            match rule_cfg.enabled {
                Some(false) => {
                    scope.exclude_packages.insert(pkg.clone());
                }
                Some(true) => {
                    return Err(Error::config(format!(
                        "{section}: member `[package.metadata.korsai]` can only disable rules (`enabled = false`) or set `exclude_paths`"
                    )));
                }
                None => {}
            }
            for pattern in &rule_cfg.exclude_paths {
                scope
                    .exclude_paths
                    .push(GlobPattern::new(&join_member_pattern(&member.dir, pattern)));
            }
        }
    }
    Ok(())
}

fn join_member_pattern(dir: &str, pattern: &str) -> String {
    let dir = dir.trim_matches('/');
    let pattern = pattern.trim_start_matches("./").trim_matches('/');
    if pattern.is_empty() {
        dir.to_owned()
    } else {
        format!("{dir}/{pattern}")
    }
}

/// Reads each `[rules.<name>]` table: its `enabled` switch, per-rule exclusions, and rule options.
fn rule_tables(tables: BTreeMap<String, toml::Table>) -> Result<ParsedRules, Error> {
    let mut switches = Vec::new();
    let mut configured = BTreeSet::new();
    let mut options = RuleOptions::default();
    let mut scopes: BTreeMap<Lint, RuleScope> = BTreeMap::new();
    for (name, mut table) in tables {
        let section = format!("[rules.{name}]");
        let lint = parse_rule(&name).map_err(|error| prefix_source(&section, error))?;
        if let Some(enabled) = table.remove("enabled") {
            let enabled = enabled
                .try_into::<bool>()
                .map_err(|error| Error::toml(format!("{section}: `enabled`"), error))?;
            switches.push((lint, enabled));
        }
        if let Some(paths) = table.remove("exclude_paths") {
            let paths = paths
                .try_into::<Vec<String>>()
                .map_err(|error| Error::toml(format!("{section}: `exclude_paths`"), error))?;
            scopes
                .entry(lint)
                .or_default()
                .exclude_paths
                .extend(paths.into_iter().map(|pattern| GlobPattern::new(&pattern)));
        }
        if let Some(packages) = table.remove("exclude_packages") {
            let packages = packages
                .try_into::<Vec<String>>()
                .map_err(|error| Error::toml(format!("{section}: `exclude_packages`"), error))?;
            scopes
                .entry(lint)
                .or_default()
                .exclude_packages
                .extend(packages.into_iter().map(|pkg| normalize_crate_name(&pkg)));
        }
        if !table.is_empty() {
            configured.insert(lint);
        }
        match lint {
            Lint::PanicReachableFromPub => {
                options.panic_reachable_from_pub = typed(table, &section)?;
            }
            Lint::SingleImplTrait => options.single_impl_trait = typed(table, &section)?,
            Lint::ShimReexport => options.shim_reexport = typed(table, &section)?,
            Lint::LongFile => options.long_file = typed(table, &section)?,
            Lint::WideDirectory => options.wide_directory = typed(table, &section)?,
            Lint::WideFile => options.wide_file = typed(table, &section)?,
            _ => {
                let _: NoOptions = typed(table, &section)?;
            }
        }
    }
    Ok(ParsedRules {
        switches,
        configured,
        options,
        scopes,
    })
}

fn typed<T: DeserializeOwned>(table: toml::Table, section: &str) -> Result<T, Error> {
    table
        .try_into()
        .map_err(|error| Error::toml(section, error))
}

fn parse_models(
    models: Option<toml::Value>,
    disable_models: &[String],
) -> Result<ModelsConfig, Error> {
    let mut config = ModelsConfig {
        disable_models: disable_models
            .iter()
            .map(|name| normalize_crate_name(name))
            .collect(),
        ..ModelsConfig::default()
    };
    let Some(value) = models else {
        return Ok(config);
    };
    match value {
        toml::Value::Array(_) => {
            config.files = value
                .try_into::<Vec<String>>()
                .map_err(|error| Error::toml("`models`", error))?;
        }
        toml::Value::Table(_) => {
            config.inline = value
                .try_into::<InlineModels>()
                .map_err(|error| Error::toml("[models]", error))?;
        }
        _ => {
            return Err(Error::config(
                "`models` must be a list of file paths or a `[models]` table",
            ));
        }
    }
    Ok(config)
}

fn select(
    configuration: &Configuration,
    file_only: Option<&[String]>,
    file_profile: Option<&Names>,
    file_ignore: &[String],
    switches: &[(Lint, bool)],
    configured: &BTreeSet<Lint>,
) -> Result<BTreeSet<Lint>, Error> {
    // Validate the config file unconditionally before applying CLI overrides.
    if file_only.is_some() && file_profile.is_some() {
        return Err(Error::config("set `profile` or `only`, not both"));
    }
    let validated_only = file_only
        .map(|only| {
            only.iter()
                .map(|name| parse_rule(name))
                .collect::<Result<BTreeSet<_>, _>>()
        })
        .transpose()?;
    let validated_profiles = file_profile
        .map(|names| {
            let mut profiles = Vec::new();
            for name in names.list() {
                profiles.extend_from_slice(parse_profile(name)?);
            }
            Ok::<_, Error>(profiles)
        })
        .transpose()?;
    let validated_ignored: Vec<Lint> = file_ignore
        .iter()
        .map(|name| parse_rule(name))
        .collect::<Result<_, _>>()?;

    if !configuration.only.is_empty() {
        return Ok(configuration
            .only
            .iter()
            .filter(|lint| !configuration.ignored.contains(lint))
            .copied()
            .collect());
    }
    let mut selected = if !configuration.profiles.is_empty() {
        in_profiles(&configuration.profiles, configured)
    } else if let Some(only) = validated_only {
        only
    } else if let Some(profiles) = validated_profiles {
        in_profiles(&profiles, configured)
    } else {
        in_profiles(&Profile::ALL, configured)
    };
    for &(lint, enabled) in switches {
        if enabled {
            selected.insert(lint);
        } else {
            selected.remove(&lint);
        }
    }
    for lint in validated_ignored {
        selected.remove(&lint);
    }
    for lint in &configuration.ignored {
        selected.remove(lint);
    }
    Ok(selected)
}

/// The rules of `profiles`, without those off by default that no option turns on.
fn in_profiles(profiles: &[Profile], configured: &BTreeSet<Lint>) -> BTreeSet<Lint> {
    RULES
        .iter()
        .filter(|rule| profiles.contains(&rule.profile))
        .map(|rule| rule.lint)
        .filter(|lint| !lint.is_opt_in() || configured.contains(lint))
        .collect()
}

/// Iterative two-pointer segment matcher where `**` matches zero or more path segments.
fn match_segments(mut pattern: &[String], mut path: &[&str]) -> bool {
    let mut star: Option<(&[String], &[&str])> = None;
    loop {
        if let Some((first_p, rest_p)) = pattern.split_first() {
            if first_p == "**" {
                pattern = rest_p;
                star = Some((rest_p, path));
                continue;
            }
            if let Some((&first_t, rest_t)) = path.split_first()
                && match_chars(first_p, first_t)
            {
                pattern = rest_p;
                path = rest_t;
                continue;
            }
        } else if path.is_empty() {
            return true;
        }
        if let Some((star_p, star_t)) = star
            && let Some((_, next_t)) = star_t.split_first()
        {
            pattern = star_p;
            path = next_t;
            star = Some((star_p, next_t));
        } else {
            return false;
        }
    }
}

/// Iterative two-pointer glob matcher over Unicode `char`s (`*` = 0+, `?` = 1 char).
fn match_chars(mut pattern: &str, mut text: &str) -> bool {
    let mut star: Option<(&str, &str)> = None;
    loop {
        if let Some((pc, rest_p)) = split_first_char(pattern) {
            if pc == '*' {
                pattern = rest_p;
                star = Some((rest_p, text));
                continue;
            }
            if let Some((tc, rest_t)) = split_first_char(text)
                && (pc == '?' || pc == tc)
            {
                pattern = rest_p;
                text = rest_t;
                continue;
            }
        } else if text.is_empty() {
            return true;
        }
        if let Some((star_p, star_t)) = star
            && let Some((_, next_t)) = split_first_char(star_t)
        {
            pattern = star_p;
            text = next_t;
            star = Some((star_p, next_t));
        } else {
            return false;
        }
    }
}

fn split_first_char(text: &str) -> Option<(char, &str)> {
    let mut chars = text.chars();
    let first = chars.next()?;
    Some((first, chars.as_str()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{File, GlobPattern, parse_models, rule_tables, select};
    use crate::config::Configuration;
    use crate::diagnostic::Lint;

    fn matches_path(pattern: &str, path: &str) -> bool {
        GlobPattern::new(pattern).matches(path)
    }

    #[test]
    fn globs_match_files_and_directories() {
        assert!(matches_path("src/generated", "src/generated/a.rs"));
        assert!(matches_path("src/generated/**", "src/generated/deep/a.rs"));
        assert!(matches_path("**/gen.rs", "crates/x/src/gen.rs"));
        assert!(matches_path(
            "crates/*/src/legacy",
            "crates/app/src/legacy/old.rs"
        ));
        assert!(matches_path("src/*.rs", "src/lib.rs"));
        assert!(matches_path("src/l?b.rs", "src/lib.rs"));
        assert!(!matches_path("src/*.rs", "src/net/mod.rs/x"));
        assert!(!matches_path("src/gen", "src/generated/a.rs"));
        assert!(!matches_path("*.rs", "src/lib.rs"));
    }

    #[test]
    fn globs_handle_unicode_question_mark_and_many_wildcards_without_blowup() {
        // `?` matches a single multi-byte Unicode character, not a single UTF-8 byte.
        assert!(matches_path("src/l?b.rs", "src/lжb.rs"));
        assert!(matches_path("src/?.rs", "src/🦀.rs"));
        assert!(!matches_path("src/?.rs", "src/🦀🦀.rs"));

        // Multiple `*` and `**` wildcards finish in polynomial time on non-matching input.
        let many_stars = "*a".repeat(20) + "b";
        let input = "a".repeat(40);
        assert!(!matches_path(&many_stars, &input));

        let many_doublestars = "**/a/".repeat(12) + "b.rs";
        let deep_path = "a/".repeat(25) + "c.rs";
        assert!(!matches_path(&many_doublestars, &deep_path));
        assert!(matches_path("**/a/**/b/*.rs", "x/a/y/z/b/file.rs"));
    }

    #[test]
    fn config_is_validated_even_when_cli_overrides_selection() {
        let cfg = Configuration {
            only: vec![Lint::Tangle],
            ..Configuration::default()
        };
        let bad_profile: File = toml::from_str("profile = \"bogus\"\n").unwrap();
        let err = select(
            &cfg,
            bad_profile.only.as_deref(),
            bad_profile.profile.as_ref(),
            &bad_profile.ignore,
            &[],
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("unknown profile `bogus`"), "{err}");

        let both: File = toml::from_str("profile = \"slop\"\nonly = [\"tangle\"]\n").unwrap();
        let err = select(
            &cfg,
            both.only.as_deref(),
            both.profile.as_ref(),
            &both.ignore,
            &[],
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("not both"), "{err}");
    }

    #[test]
    fn rejects_both_workspace_and_package_metadata_tables() {
        let dir = std::env::temp_dir().join(format!("korsai-both-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            r#"
[workspace.metadata.korsai]
profile = "slop"

[package.metadata.korsai]
profile = "architecture"
"#,
        )
        .unwrap();
        let err = super::read(&dir).err().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            err.to_string().contains("keep one")
                && err.to_string().contains("[workspace.metadata.korsai]")
                && err.to_string().contains("[package.metadata.korsai]"),
            "{err}"
        );
    }

    #[test]
    fn models_list_and_disable_models_parse_and_normalize() {
        let file: File = toml::from_str(
            r#"
models = ["models/a.toml", "models/b.toml"]
disable_models = ["hmac", "serde-json"]
"#,
        )
        .unwrap();
        let models = parse_models(file.models, &file.disable_models).unwrap();
        assert_eq!(models.files, vec!["models/a.toml", "models/b.toml"]);
        assert!(models.disable_models.contains("hmac"));
        assert!(models.disable_models.contains("serde_json"));
    }

    #[test]
    fn inline_models_table_parses_all_sections_and_files() {
        let file: File = toml::from_str(
            r#"
[models]
files = ["extra.toml"]

[models.time_in_test]
sleep = ["custom::sleep"]
now = ["custom::now"]

[models.panics]
infallible = ["custom::ok"]

[models.silent_error]
normal_err = ["custom::close"]

[models.blocking]
calls = ["custom::sync_io"]
"#,
        )
        .unwrap();
        let models = parse_models(file.models, &file.disable_models).unwrap();
        assert_eq!(models.inline.files, vec!["extra.toml"]);
        assert!(models.inline.time_in_test.sleep.contains("custom::sleep"));
        assert!(models.inline.time_in_test.now.contains("custom::now"));
        assert!(models.inline.panics.infallible.contains("custom::ok"));
        assert!(
            models
                .inline
                .silent_error
                .normal_err
                .contains("custom::close")
        );
        assert!(models.inline.blocking.calls.contains("custom::sync_io"));
    }

    #[test]
    fn unknown_field_or_bad_type_in_models_is_rejected() {
        let bad_field: File = toml::from_str("[models.panics]\nbogus = [\"a::b\"]\n").unwrap();
        let err = parse_models(bad_field.models, &bad_field.disable_models).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");

        let bad_type: File = toml::from_str("models = 123\n").unwrap();
        let err = parse_models(bad_type.models, &bad_type.disable_models).unwrap_err();
        assert!(err.to_string().contains("list of file paths"), "{err}");
    }

    #[test]
    fn toml_errors_end_without_a_line_break() {
        let file: File = toml::from_str("[rules.tangle]\nenable = false\n").unwrap();
        let message = rule_tables(file.rules).unwrap_err().to_string();
        assert!(
            message.starts_with("[rules.tangle]: unknown field `enable`"),
            "{message:?}"
        );
        assert!(!message.ends_with('\n'), "{message:?}");
    }

    #[test]
    fn panic_reachable_rule_options_parse_and_reject_unknown_values() {
        let file: File = toml::from_str(
            r#"
[rules.panic-reachable-from-pub]
allow = ["expect", "poisoned", "assert", "unreachable", "panic", "indexing"]
ignore_error_types = ["std::sync::PoisonError"]
"#,
        )
        .unwrap();
        let options = rule_tables(file.rules).unwrap().options;
        assert_eq!(
            options.panic_reachable_from_pub.allow,
            vec![
                super::AllowPanic::Expect,
                super::AllowPanic::Poisoned,
                super::AllowPanic::Assert,
                super::AllowPanic::Unreachable,
                super::AllowPanic::Panic,
                super::AllowPanic::Indexing,
            ]
        );
        assert_eq!(
            options.panic_reachable_from_pub.ignore_error_types,
            vec!["std::sync::PoisonError"]
        );

        for invalid in ["unwrap", "macro", "call", "todo", "not-a-kind"] {
            let bad: File = toml::from_str(&format!(
                "[rules.panic-reachable-from-pub]\nallow = [\"{invalid}\"]\n"
            ))
            .unwrap();
            assert!(
                rule_tables(bad.rules).is_err(),
                "`{invalid}` should be rejected"
            );
        }
    }

    #[test]
    fn layout_rule_options_parse_and_reject_unknown_keys() {
        let options = |text: &str| {
            let file: File = toml::from_str(text).unwrap();
            rule_tables(file.rules).map(|rules| rules.options)
        };
        let defaults = options("").unwrap();
        assert_eq!(defaults.long_file.max_lines, 2_000);
        assert!(!defaults.long_file.skip_blank_lines && !defaults.long_file.skip_comments);
        assert_eq!(defaults.wide_directory.max_entries, 15);
        assert_eq!(defaults.wide_file.max_items, 15);

        let set = options(
            "[rules.long-file]\nmax_lines = 250\nskip_comments = true\n\n[rules.wide-directory]\nmax_entries = 30\n\n[rules.wide-file]\nmax_items = 5\n",
        )
        .unwrap();
        assert_eq!(set.long_file.max_lines, 250);
        assert!(!set.long_file.skip_blank_lines && set.long_file.skip_comments);
        assert_eq!(set.wide_directory.max_entries, 30);
        assert_eq!(set.wide_file.max_items, 5);

        for invalid in [
            "[rules.long-file]\nmax_lines = -1\n",
            "[rules.long-file]\nmax_entries = 5\n",
            "[rules.wide-directory]\nmax_lines = 5\n",
            "[rules.wide-file]\nmax_entries = 5\n",
        ] {
            assert!(options(invalid).is_err(), "`{invalid}` should be rejected");
        }
    }

    #[test]
    fn member_package_metadata_and_per_rule_exclusions_scope_precisely() {
        let dir = std::env::temp_dir().join(format!("korsai-member-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/stdlib")).unwrap();
        std::fs::create_dir_all(dir.join("crates/legacy")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            r#"
[workspace]
members = ["crates/stdlib", "crates/legacy"]

[workspace.metadata.korsai]
exclude_packages = ["extra-ignored"]

[workspace.metadata.korsai.rules.silent-error]
exclude_packages = ["other-pkg"]
exclude_paths = ["crates/app/src/generated/**"]
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/stdlib/Cargo.toml"),
            r#"
[package]
name = "jrsonnet-stdlib"
version = "0.1.0"
edition = "2024"

[package.metadata.korsai]
ignore = ["bool-literal-argument"]
exclude_paths = ["src/vendor/**"]
generated = ["src/gen/**"]

[package.metadata.korsai.rules.long-file]
exclude_paths = ["src/builtins.rs"]
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/legacy/Cargo.toml"),
            r#"
[package]
name = "legacy-crate"
version = "0.1.0"
edition = "2024"

[package.metadata.korsai]
exclude = true
"#,
        )
        .unwrap();

        let members = vec![
            super::WorkspaceMember {
                name: "jrsonnet-stdlib".to_owned(),
                dir: "crates/stdlib".to_owned(),
            },
            super::WorkspaceMember {
                name: "legacy-crate".to_owned(),
                dir: "crates/legacy".to_owned(),
            },
        ];
        let settings = super::Settings::load(&Configuration::default(), &dir, &members).unwrap();

        assert!(settings.out_of_scope("crates/legacy/src/lib.rs", Some("legacy_crate")));
        assert!(settings.out_of_scope("crates/extra/src/lib.rs", Some("extra_ignored")));
        assert!(settings.out_of_scope("crates/stdlib/src/vendor/a.rs", Some("jrsonnet_stdlib")));
        assert!(settings.generated("crates/stdlib/src/gen/out.rs"));
        assert!(!settings.out_of_scope("crates/stdlib/src/lib.rs", Some("jrsonnet_stdlib")));

        assert!(settings.rule_excluded(
            Lint::BoolLiteralArgument,
            "crates/stdlib/src/lib.rs",
            Some("jrsonnet_stdlib")
        ));
        assert!(!settings.rule_excluded(
            Lint::BoolLiteralArgument,
            "crates/app/src/lib.rs",
            Some("app")
        ));
        assert!(!settings.rule_excluded(
            Lint::SilentError,
            "crates/stdlib/src/lib.rs",
            Some("jrsonnet_stdlib")
        ));
        assert!(settings.rule_excluded(
            Lint::LongFile,
            "crates/stdlib/src/builtins.rs",
            Some("jrsonnet_stdlib")
        ));
        assert!(!settings.rule_excluded(
            Lint::LongFile,
            "crates/stdlib/src/other.rs",
            Some("jrsonnet_stdlib")
        ));
        assert!(settings.rule_excluded(
            Lint::SilentError,
            "crates/other/src/lib.rs",
            Some("other_pkg")
        ));
        assert!(settings.rule_excluded(
            Lint::SilentError,
            "crates/app/src/generated/foo.rs",
            Some("app")
        ));

        // Member metadata must reject trying to re-enable a rule via `enabled = true`.
        std::fs::write(
            dir.join("crates/stdlib/Cargo.toml"),
            r#"
[package]
name = "jrsonnet-stdlib"
version = "0.1.0"
edition = "2024"

[package.metadata.korsai.rules.bool-literal-argument]
enabled = true
"#,
        )
        .unwrap();
        let err = super::Settings::load(&Configuration::default(), &dir, &members)
            .err()
            .unwrap();
        assert!(err.to_string().contains("can only disable rules"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
