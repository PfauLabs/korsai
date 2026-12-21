use clap::Parser;
use serde::{Deserialize, Serialize};

/// Clap parser exercising unit fields, parse-time relationship attributes, sibling references,
/// explicit `id = "..."` references, and a truly inert flag.
#[derive(Debug, Parser)]
pub struct Cli {
    #[arg(long, default_value = "localhost")]
    pub host: String,
    #[arg(long, default_value = "auto")]
    pub color: String,
    #[arg(long, action = clap::ArgAction::SetTrue)]
    pub marker_unit: (),
    #[arg(long, overrides_with = "color")]
    pub no_color: bool,
    #[arg(long, conflicts_with = "host")]
    pub offline: bool,
    #[arg(long, group = "mode")]
    pub fast: bool,
    #[arg(long, requires = "host")]
    pub verify: bool,
    #[arg(long)]
    pub preset: bool,
    #[arg(id = "custom_flag", long)]
    pub raw_flag: bool,
    #[arg(long, default_value_if("preset", "true", "json"))]
    pub output_format: Option<String>,
    #[arg(long, required_unless_present = "custom_flag")]
    pub target: Option<String>,
    #[arg(long)]
    pub truly_inert_flag: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LockConfig {
    pub version: u32,
    pub vcs: VcsEntry,
    pub unused_opt: Option<String>,
    pub unused_default: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct VcsEntry {
    pub r#type: String,
    pub url: String,
    pub unused_vcs_field: Option<String>,
}

/// Round-tripped only (loaded and saved back, never constructed via struct literal).
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RoundTripConfig {
    pub active: bool,
    pub dead_roundtrip: bool,
}

/// Deserialized only (never serialized), even though constructed via struct literal.
#[derive(Debug, Default, Deserialize)]
pub struct DeserOnlyConfig {
    pub name: String,
    pub deser_only_unused: String,
}

fn load_lock(text: &str) -> LockConfig {
    serde_json::from_str(text).unwrap_or_default()
}

fn save_lock(lock: &LockConfig) -> String {
    serde_json::to_string(lock).unwrap_or_default()
}

fn build_lock(url: String) -> LockConfig {
    LockConfig {
        version: 1,
        vcs: VcsEntry {
            r#type: "git".to_owned(),
            url,
            unused_vcs_field: None,
        },
        unused_opt: None,
        unused_default: Default::default(),
    }
}

fn roundtrip(text: &str) -> String {
    let cfg: RoundTripConfig = serde_json::from_str(text).unwrap_or_default();
    let _ = cfg.active;
    serde_json::to_string(&cfg).unwrap_or_default()
}

fn load_deser_only(text: &str) -> DeserOnlyConfig {
    serde_json::from_str(text).unwrap_or_else(|_| DeserOnlyConfig {
        name: "fallback".to_owned(),
        deser_only_unused: "written-never-serialized".to_owned(),
    })
}

fn main() {
    let cli = Cli::parse();
    let lock = load_lock(&cli.host);
    let built = build_lock(lock.vcs.url.clone());
    let deser = load_deser_only(&cli.color);
    println!(
        "{} {:?} {:?} {} {} {} {}",
        cli.color,
        cli.output_format,
        cli.target,
        lock.version,
        save_lock(&built),
        roundtrip("{}"),
        deser.name,
    );
}
