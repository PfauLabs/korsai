# `inert-config-field`

**Profile:** slop · **Severity:** error · **Category:** Dead & hollow layers

Catches fields on user-loaded configuration structs or enums (`serde::Deserialize` or clap `Parser`/`Args`/`Subcommand`) that production code never reads. Exposes dead knobs accepted without effect or error—often missed by rustc's `dead_code` lint because derived `Deserialize`/`Debug` touch `pub` fields.

## What it catches

```rust
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub port: u16,
    pub retry_backoff_ms: u64, // reported: nothing reads it
}
```

- **Production-loaded configuration types:**
  - Clap parsers (`Cli::parse()` and nested `Args`/`Subcommand` types).
  - `#[derive(Deserialize)]` types loaded through config crates (`toml`, `serde_yaml`, `config`, `figment`, `envy`, `confy`, `ron`, `json5`, etc.).
  - `#[derive(Deserialize)]` types loaded generically (`serde_json::from_str`/`from_value`, `DeserializeOwned` helpers, or `axum::{Json, extract::Query, Form}` / `rmcp` `Parameters<T>`, including `#[tool]` macros) whose name ends in `Config`, `Configuration`, `Settings`, `Options`, `Opts`, `Args`, `Arguments`, `Cli`, `Conf`, `Params`, `Parameters`, `Preferences`, or `Prefs`.
  - Config types nested inside fields of the above (including `#[serde(flatten)]` and `#[command(subcommand)]`).
- **Real reads only:** User-written field projections (`config.port`), struct patterns, and enum variant matches in production code count. Derived impls (`Deserialize`, `Serialize`, `Debug`, `Clone`, `PartialEq`), assignments, and test-only reads (noted in the finding) do not.
- **Protocol payloads ignored:** General `Deserialize` wire/API types without a config suffix (e.g., `reqwest::Response::json`, `Json<CreateOrder>`) are left alone.

## Example

```text
error[inert-config-field]: config field `Cli::dry_run` is accepted through clap but read only by derived impls
  --> src/cli.rs:11:9
   |
11 |     pub dry_run: bool,
   |         ^^^^^^^
   = evidence: production code parses `Cli`, but nothing outside derived impls (`Parser`, `Debug`, `Clone`, ...) reads `Cli::dry_run`
   = fix: read `Cli::dry_run` where the setting should take effect, or delete the field and its documentation
   = legit if: `Cli::dry_run` is accepted only so that older command lines keep working; then add `// korsai-ignore[inert-config-field]: <reason>`
```

## How to fix

- Read the field where the setting should take effect, or delete the field and its documentation.
- When removing a field that older config files may still supply, add `#[serde(default)]` on its replacement or disable `#[serde(deny_unknown_fields)]`.

## Exemptions & limitations

- **Publishable libraries:** Exported types of publishable crates (explicit `publish` registry, or no `publish = false` with `description` and `license`/`license-file`) are exempt; internal workspace libraries lacking crates.io metadata are still checked (unlike `unwired-code` and `single-impl-trait`). A library that another Cargo project of the same repository, outside the workspace, builds by path counts as publishable.
- **Skipped, flattened, and hand-written:** `#[serde(skip)]`, `#[serde(skip_deserializing)]`, `#[arg(skip)]`, tuple fields (`Serve(ServeArgs)`), and hand-written `Deserialize` impls are skipped; `#[serde(flatten)]`/`#[command(flatten)]` and tuple-wrapped types are judged on their nested named fields.
- **Serialize-only vs round-trip:** Types that production only serializes (and nested config types in them) count as read even if output is unused; types both deserialized and serialized (round-tripped) are still checked, so passthrough fields read only by a UI or child process need a suppression. Never-loaded `Deserialize` types are left to `unwired-code`.
- **Load & read visibility:** Loads are detected via callee trait bounds (`Deserialize`, `DeserializeOwned`, clap traits) and `axum`/`rmcp` handler extractors—non-generic helpers, `dyn` erasure, other frameworks (`actix_web`, `axum_extra`), general-format loads without a config suffix, and string/reflection macro reads are not seen.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[inert-config-field]: <reason>` for the whole file):

```rust
// korsai-ignore[inert-config-field]: <reason>
```

`#[allow(dead_code, reason = "...")]` or `#[expect(dead_code, reason = "...")]` on the field also suppresses this rule.
