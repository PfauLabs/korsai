use std::ffi::OsString;
use std::io::IsTerminal as _;
use std::path::PathBuf;

use lexopt::prelude::*;

use crate::diagnostic::{Error, Lint};
use crate::rules::{Profile, parse_profile, parse_rule};

pub const USAGE: &str = "usage: korsai [check] [<workspace>] [options]
       korsai fix [<workspace>] [options] [--dry-run] [--allow-dirty]
       korsai setup [--target <triple>]

Lints the Cargo workspace at <workspace>, the current directory by default.
Names and types are resolved by rustc in one configuration: the host target,
or --target, with the features Cargo enables.

Rule selection:
  --profile <profiles>     slop, architecture or all (default); repeat or
                           separate with commas
  --only <rules>           run exactly these rules
  --ignore <rules>         skip these rules

  slop:          silent-error, stringly-error, blocking-in-async, unwired-code,
                 single-impl-trait, time-in-test, error-source-erasure,
                 detached-fallible-task, held-across-await, fake-implementation,
                 inert-config-field, test-only-api, stringly-matched-error,
                 duplicate-body
  architecture:  tangle, module-cycle, pass-through-layer, field-leak,
                 log-and-swallow, impl-away-from-type,
                 accessor-beside-pub-field, synonym-function, shim-reexport,
                 pub-without-workspace-user, dependency-for-one-item,
                 bool-literal-argument,
                 tuple-return-indexed, forwarding-wrapper,
                 panic-reachable-from-pub, unwrap-on-lookup,
                 single-instantiation-generic, untyped-json
  off by default: long-file, wide-directory, wide-file; the settings of a
                 rule or --only turn it on

  [workspace.metadata.korsai] in the root Cargo.toml sets the same choices;
  flags override it.

Findings:
  --since <revision>       report only what is new since the branch left
                           <revision>, such as origin/main; HEAD is the last
                           commit
  --baseline <file>        hide findings recorded in <file>, report new ones
  --write-baseline <file>  record the current findings in <file> and pass
  --format <format>        text (default), json or sarif
  --json                   same as --format json
  --color <when>           auto (default: on a terminal, unless NO_COLOR is
                           set), always or never; colors text output

Build:
  --target <triple>  -F, --features <features>  --all-features
  --no-default-features
  --exclude <packages>     leave these workspace packages out; repeat or
                           separate with commas
  --reuse <mode>           what an unchanged crate keeps when one below it
                           changed: strict compiles it again, fast does not
                           when korsai finds that it cannot see the change;
                           auto (default) is strict when CI is set
  --facts-manifest <file>  analyze pre-extracted `korsai-driver` facts without
                           running Cargo (for Bazel and other build systems)

Fix:
  korsai fix               make the changes that findings of the selected rules
                           ask for where korsai can (pub-without-workspace-user,
                           accessor-beside-pub-field, unused unwired-code,
                           shim-reexport, synonym getters),
                           keep those with which the workspace still builds,
                           and count the findings left for a person
  --dry-run                only report what would change
  --allow-dirty            fix a work tree with uncommitted changes

Setup:
  korsai setup             install the pinned nightly toolchain via rustup
                           (not needed for a standalone bundle)
  --target <triple>        also install that target's standard library

Suppress a finding with a reason, above it or at the end of its line:
  // korsai-ignore[<rule>]: <reason>
  // korsai-ignore-file[<rule>]: <reason>    for the whole file";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Text,
    Json,
    Sarif,
}

/// Whether text output carries ANSI colors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Color {
    /// Colors when standard output is a terminal and `NO_COLOR` is unset or empty.
    #[default]
    Auto,
    Always,
    Never,
}

impl Color {
    #[must_use]
    pub fn enabled(self) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => {
                std::io::stdout().is_terminal()
                    && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
            }
        }
    }
}

/// When korsai uses what an earlier run compiled (`docs/build-cache.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Reuse {
    /// Strict when the variable `CI` is set, else fast.
    #[default]
    Auto,
    /// Also when a crate below changed in a way that korsai finds to be out of sight.
    Fast,
    /// Only when the compiler would read the very same input.
    Strict,
}

impl Reuse {
    #[must_use]
    pub fn is_strict(self) -> bool {
        match self {
            Self::Auto => std::env::var_os("CI").is_some(),
            Self::Fast => false,
            Self::Strict => true,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct Configuration {
    pub root: PathBuf,
    pub target: Option<String>,
    pub features: Vec<String>,
    pub all_features: bool,
    pub no_default_features: bool,
    pub exclude: Vec<String>,
    pub reuse: Reuse,
    pub format: Format,
    pub color: Color,
    /// Profiles chosen on the command line; they replace the settings' choice.
    pub profiles: Vec<Profile>,
    /// Rules chosen with `--only`; they replace every other selection.
    pub only: Vec<Lint>,
    pub ignored: Vec<Lint>,
    pub baseline: Option<PathBuf>,
    pub write_baseline: Option<PathBuf>,
    /// The git revision whose findings are left out (`--since`).
    pub since: Option<String>,
    /// Whether the workspace is a copy that is deleted after the check.
    pub temporary: bool,
    /// Pre-extracted facts manifest JSON (`--facts-manifest`); bypasses Cargo completely.
    pub facts_manifest: Option<PathBuf>,
}

/// The options of `korsai fix`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Fixing {
    /// `--dry-run`: report the fixes, then put the files back.
    pub dry_run: bool,
    /// `--allow-dirty`: fix a work tree with uncommitted changes.
    pub allow_dirty: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Run,
    Fix(Fixing),
    Setup,
    Help,
    Version,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Check,
    Fix(Fixing),
    Setup,
}

/// Reads the command line arguments that follow the program name.
///
/// # Errors
///
/// Returns an error for an unknown flag, a flag without its value, a boolean flag
/// given a value, a non-setup flag under `korsai setup`, an unknown rule, profile
/// or format, a workspace path that does not exist, or a second workspace path.
pub fn parse<I, S>(arguments: I) -> Result<(Request, Configuration), Error>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut configuration = Configuration {
        root: PathBuf::from("."),
        ..Configuration::default()
    };
    let mut parser = lexopt::Parser::from_args(arguments);
    let mut root = None;
    let mut command: Option<Command> = None;
    let mut non_setup_flag: Option<String> = None;
    while let Some(arg) = parser.next().map_err(cli_error)? {
        match arg {
            Short('h') => return Ok((Request::Help, configuration)),
            Long("help") => {
                reject_inline_value("help", &mut parser)?;
                return Ok((Request::Help, configuration));
            }
            Short('V') => return Ok((Request::Version, configuration)),
            Long("version") => {
                reject_inline_value("version", &mut parser)?;
                return Ok((Request::Version, configuration));
            }
            Long("target") => {
                configuration.target = Some(take_string(&mut parser)?);
            }
            Long("dry-run") if let Some(Command::Fix(fix)) = &mut command => {
                reject_inline_value("dry-run", &mut parser)?;
                fix.dry_run = true;
            }
            Long("allow-dirty") if let Some(Command::Fix(fix)) = &mut command => {
                reject_inline_value("allow-dirty", &mut parser)?;
                fix.allow_dirty = true;
            }
            Long(flag) if command == Some(Command::Setup) => {
                return Err(Error::cli(format!(
                    "`--{flag}` cannot be used with `korsai setup`"
                )));
            }
            Short(flag) if command == Some(Command::Setup) => {
                return Err(Error::cli(format!(
                    "`-{flag}` cannot be used with `korsai setup`"
                )));
            }
            Long(flag) => {
                let option = LongOption::parse(flag)?;
                non_setup_flag.get_or_insert_with(|| format!("--{}", option.name()));
                apply_long_option(option, &mut parser, &mut configuration)?;
            }
            Short('F') => {
                non_setup_flag.get_or_insert_with(|| "-F".to_owned());
                push_features(&take_string(&mut parser)?, &mut configuration);
            }
            Short(flag) => return Err(Error::cli(format!("unknown option `-{flag}`"))),
            Value(value) => {
                parse_positional(value, &mut command, &mut root, non_setup_flag.as_deref())?;
            }
        }
    }
    if command == Some(Command::Setup) {
        return Ok((Request::Setup, configuration));
    }
    if matches!(command, Some(Command::Fix(_))) && configuration.write_baseline.is_some() {
        return Err(Error::cli("`korsai fix` does not write a baseline"));
    }
    if configuration.since.is_some() {
        if matches!(command, Some(Command::Fix(_))) || configuration.write_baseline.is_some() {
            return Err(Error::cli(
                "`--since` only works with `korsai check` that reports findings",
            ));
        }
        if configuration.facts_manifest.is_some() {
            return Err(Error::cli(
                "`--since` cannot be used with `--facts-manifest`: korsai needs Cargo to check the older state; use `--baseline`",
            ));
        }
    }
    if configuration.facts_manifest.is_some() {
        if matches!(command, Some(Command::Fix(_))) {
            return Err(Error::cli(
                "`korsai fix` cannot be used with `--facts-manifest`",
            ));
        }
        if configuration.target.is_some()
            || configuration.all_features
            || configuration.no_default_features
            || !configuration.features.is_empty()
            || !configuration.exclude.is_empty()
        {
            return Err(Error::cli(
                "Cargo build flags (`--target`, `--features`, `--all-features`, `--no-default-features`, `--exclude`) cannot be used with `--facts-manifest`",
            ));
        }
    }
    if let Some(root) = root {
        configuration.root = root;
    }
    let request = match command {
        Some(Command::Fix(fixing)) => Request::Fix(fixing),
        Some(Command::Check) | None => Request::Run,
        Some(Command::Setup) => Request::Setup,
    };
    Ok((request, configuration))
}

fn parse_positional(
    value: OsString,
    command: &mut Option<Command>,
    root: &mut Option<PathBuf>,
    non_setup_flag: Option<&str>,
) -> Result<(), Error> {
    if root.is_none()
        && command.is_none()
        && let Some(sub) = value.to_str()
    {
        match sub {
            "check" => {
                *command = Some(Command::Check);
                return Ok(());
            }
            "setup" => {
                if let Some(bad) = non_setup_flag {
                    return Err(Error::cli(format!(
                        "`{bad}` cannot be used with `korsai setup`"
                    )));
                }
                *command = Some(Command::Setup);
                return Ok(());
            }
            "fix" => {
                *command = Some(Command::Fix(Fixing::default()));
                return Ok(());
            }
            _ => {}
        }
    }
    if *command == Some(Command::Setup) {
        return Err(Error::cli(format!(
            "unexpected argument `{}`",
            value.to_string_lossy()
        )));
    }
    if root.is_none() {
        let path = PathBuf::from(value);
        if !path.exists() {
            return Err(Error::cli(format!(
                "unknown command or path `{}`",
                path.display()
            )));
        }
        *root = Some(path);
        Ok(())
    } else {
        Err(Error::cli(format!(
            "unexpected argument `{}`",
            value.to_string_lossy()
        )))
    }
}

fn cli_error(error: lexopt::Error) -> Error {
    match error {
        lexopt::Error::MissingValue { option } => Error::cli(format!(
            "{} needs a value",
            option.unwrap_or_else(|| "option".to_owned())
        )),
        lexopt::Error::UnexpectedValue { option, .. } => {
            Error::cli(format!("`--{option}` does not take a value"))
        }
        lexopt::Error::UnexpectedOption(option) => Error::cli(format!("unknown option `{option}`")),
        other => Error::cli(other.to_string()),
    }
}

fn reject_inline_value(flag: &str, parser: &mut lexopt::Parser) -> Result<(), Error> {
    if parser.optional_value().is_some() {
        return Err(Error::cli(format!("`--{flag}` does not take a value")));
    }
    Ok(())
}

fn take_string(parser: &mut lexopt::Parser) -> Result<String, Error> {
    parser.value().and_then(ValueExt::string).map_err(cli_error)
}

fn take_path(parser: &mut lexopt::Parser) -> Result<PathBuf, Error> {
    parser.value().map(PathBuf::from).map_err(cli_error)
}

fn push_features(raw: &str, configuration: &mut Configuration) {
    configuration.features.extend(
        raw.split([',', ' '])
            .filter(|feature| !feature.is_empty())
            .map(str::to_owned),
    );
}

#[derive(Clone, Copy)]
enum LongOption {
    Json,
    Format,
    Color,
    Reuse,
    Profile,
    Only,
    Baseline,
    WriteBaseline,
    Since,
    AllFeatures,
    NoDefaultFeatures,
    Features,
    Exclude,
    Ignore,
    FactsManifest,
}

impl LongOption {
    fn parse(flag: &str) -> Result<Self, Error> {
        match flag {
            "json" => Ok(Self::Json),
            "format" => Ok(Self::Format),
            "color" => Ok(Self::Color),
            "reuse" => Ok(Self::Reuse),
            "profile" => Ok(Self::Profile),
            "only" => Ok(Self::Only),
            "baseline" => Ok(Self::Baseline),
            "write-baseline" => Ok(Self::WriteBaseline),
            "since" => Ok(Self::Since),
            "all-features" => Ok(Self::AllFeatures),
            "no-default-features" => Ok(Self::NoDefaultFeatures),
            "features" => Ok(Self::Features),
            "exclude" => Ok(Self::Exclude),
            "ignore" => Ok(Self::Ignore),
            "facts-manifest" => Ok(Self::FactsManifest),
            _ => Err(Error::cli(format!("unknown option `--{flag}`"))),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Format => "format",
            Self::Color => "color",
            Self::Reuse => "reuse",
            Self::Profile => "profile",
            Self::Only => "only",
            Self::Baseline => "baseline",
            Self::WriteBaseline => "write-baseline",
            Self::Since => "since",
            Self::AllFeatures => "all-features",
            Self::NoDefaultFeatures => "no-default-features",
            Self::Features => "features",
            Self::Exclude => "exclude",
            Self::Ignore => "ignore",
            Self::FactsManifest => "facts-manifest",
        }
    }
}

fn apply_long_option(
    option: LongOption,
    parser: &mut lexopt::Parser,
    configuration: &mut Configuration,
) -> Result<(), Error> {
    match option {
        LongOption::Json => {
            reject_inline_value(option.name(), parser)?;
            configuration.format = Format::Json;
        }
        LongOption::Format => {
            configuration.format = parse_format(&take_string(parser)?)?;
        }
        LongOption::Color => {
            configuration.color = parse_color(&take_string(parser)?)?;
        }
        LongOption::Reuse => {
            configuration.reuse = parse_reuse(&take_string(parser)?)?;
        }
        LongOption::Profile => {
            for name in names(&take_string(parser)?) {
                configuration
                    .profiles
                    .extend_from_slice(parse_profile(name)?);
            }
        }
        LongOption::Only => {
            for name in names(&take_string(parser)?) {
                configuration.only.push(parse_rule(name)?);
            }
        }
        LongOption::Baseline => {
            configuration.baseline = Some(take_path(parser)?);
        }
        LongOption::WriteBaseline => {
            configuration.write_baseline = Some(take_path(parser)?);
        }
        LongOption::Since => {
            let revision = take_string(parser)?;
            if revision.is_empty() {
                return Err(Error::cli("--since needs a value"));
            }
            configuration.since = Some(revision);
        }
        LongOption::AllFeatures => {
            reject_inline_value(option.name(), parser)?;
            configuration.all_features = true;
        }
        LongOption::NoDefaultFeatures => {
            reject_inline_value(option.name(), parser)?;
            configuration.no_default_features = true;
        }
        LongOption::Features => {
            push_features(&take_string(parser)?, configuration);
        }
        LongOption::Exclude => {
            configuration
                .exclude
                .extend(names(&take_string(parser)?).map(str::to_owned));
        }
        LongOption::Ignore => {
            for name in names(&take_string(parser)?) {
                configuration.ignored.push(parse_rule(name)?);
            }
        }
        LongOption::FactsManifest => {
            configuration.facts_manifest = Some(take_path(parser)?);
        }
    }
    Ok(())
}

fn parse_format(name: &str) -> Result<Format, Error> {
    match name {
        "text" => Ok(Format::Text),
        "json" => Ok(Format::Json),
        "sarif" => Ok(Format::Sarif),
        other => Err(Error::cli(format!(
            "unknown format `{other}` (known formats: text, json, sarif)"
        ))),
    }
}

fn parse_color(name: &str) -> Result<Color, Error> {
    match name {
        "auto" => Ok(Color::Auto),
        "always" => Ok(Color::Always),
        "never" => Ok(Color::Never),
        other => Err(Error::cli(format!(
            "unknown color mode `{other}` (known modes: auto, always, never)"
        ))),
    }
}

fn parse_reuse(name: &str) -> Result<Reuse, Error> {
    match name {
        "auto" => Ok(Reuse::Auto),
        "fast" => Ok(Reuse::Fast),
        "strict" => Ok(Reuse::Strict),
        other => Err(Error::cli(format!(
            "unknown reuse mode `{other}` (known modes: auto, fast, strict)"
        ))),
    }
}

fn names(list: &str) -> impl Iterator<Item = &str> {
    list.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|&s| s.to_owned()).collect()
    }

    #[test]
    fn check_subcommand_is_parsed_and_check_fix_is_rejected() {
        let (request, config) = parse(args(&["check", "."])).unwrap();
        assert_eq!(request, Request::Run);
        assert_eq!(config.root, PathBuf::from("."));

        let err = parse(args(&["check", "fix"])).unwrap_err();
        assert!(
            err.to_string().contains("unknown command or path `fix`"),
            "{err}"
        );
    }

    #[test]
    fn reuse_takes_a_known_mode() {
        for (mode, expected) in [
            ("auto", Reuse::Auto),
            ("fast", Reuse::Fast),
            ("strict", Reuse::Strict),
        ] {
            let (_, config) = parse(args(&["--reuse", mode])).unwrap();
            assert_eq!(config.reuse, expected);
        }
        let err = parse(args(&["--reuse", "loose"])).unwrap_err();
        assert!(err.to_string().contains("unknown reuse mode"), "{err}");
    }

    #[test]
    fn boolean_flags_reject_inline_values() {
        for bad in [
            vec!["fix", "--dry-run=false"],
            vec!["fix", "--allow-dirty=true"],
            vec!["--all-features=false"],
            vec!["--no-default-features=false"],
            vec!["--json=no"],
            vec!["--help=1"],
            vec!["--version=1"],
        ] {
            let err = parse(args(&bad)).unwrap_err();
            assert!(
                err.to_string().contains("does not take a value"),
                "{bad:?}: {err}"
            );
        }
    }

    #[test]
    fn setup_rejects_non_setup_flags() {
        for bad in [
            vec!["setup", "--json"],
            vec!["setup", "--profile", "slop"],
            vec!["setup", "--all-features"],
            vec!["--json", "setup"],
        ] {
            let err = parse(args(&bad)).unwrap_err();
            assert!(
                err.to_string()
                    .contains("cannot be used with `korsai setup`"),
                "{bad:?}: {err}"
            );
        }

        let (request, config) =
            parse(args(&["setup", "--target", "wasm32-unknown-unknown"])).unwrap();
        assert_eq!(request, Request::Setup);
        assert_eq!(config.target.as_deref(), Some("wasm32-unknown-unknown"));
    }

    #[test]
    fn supports_attached_short_features_and_double_dash() {
        let (request, config) = parse(["-Fa,b", "--", "."]).unwrap();
        assert_eq!(request, Request::Run);
        assert_eq!(config.features, vec!["a", "b"]);
        assert_eq!(config.root, PathBuf::from("."));
    }

    #[test]
    fn facts_manifest_parses_and_rejects_incompatible_flags() {
        let (request, config) =
            parse(args(&["check", "--facts-manifest", "out/manifest.json"])).unwrap();
        assert_eq!(request, Request::Run);
        assert_eq!(
            config.facts_manifest,
            Some(PathBuf::from("out/manifest.json"))
        );

        for bad in [
            vec!["fix", "--facts-manifest", "out/manifest.json"],
            vec!["setup", "--facts-manifest", "out/manifest.json"],
            vec!["check", "--facts-manifest", "m.json", "--all-features"],
            vec![
                "check",
                "--facts-manifest",
                "m.json",
                "--target",
                "x86_64-unknown-linux-gnu",
            ],
            vec!["check", "--facts-manifest", "m.json", "--exclude", "a"],
        ] {
            assert!(parse(args(&bad)).is_err(), "`{bad:?}` should be rejected");
        }
    }
}
