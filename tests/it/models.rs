//! Integration tests for declarative crate models (`models/*.toml`, `[models]`, `disable_models`,
//! trait-method-on-concrete-Self matching, semver gating, and cache invalidation).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use korsai::{Configuration, Report, check, parse};

const CRYPTO_COMMON_SRC: &str = "#[derive(Debug)]
pub struct InvalidLength;

pub trait KeyInit: Sized {
    fn new_from_slice(key: &[u8]) -> Result<Self, InvalidLength>;
}
";

const DIGEST_SRC: &str = "pub use crypto_common::{InvalidLength, KeyInit};

pub mod core_api {
    use crypto_common::{InvalidLength, KeyInit};

    pub struct CoreWrapper<T>(pub T);

    impl<T: KeyInit> KeyInit for CoreWrapper<T> {
        fn new_from_slice(key: &[u8]) -> Result<Self, InvalidLength> {
            Ok(Self(T::new_from_slice(key)?))
        }
    }
}
";

const HMAC_SRC: &str = "use core::marker::PhantomData;
pub use digest::KeyInit;

pub struct HmacCore<D>(PhantomData<D>);

impl<D> KeyInit for HmacCore<D> {
    fn new_from_slice(_key: &[u8]) -> Result<Self, digest::InvalidLength> {
        Ok(Self(PhantomData))
    }
}

pub type Hmac<D> = digest::core_api::CoreWrapper<HmacCore<D>>;

pub struct SimpleHmac<D>(PhantomData<D>);

impl<D> KeyInit for SimpleHmac<D> {
    fn new_from_slice(_key: &[u8]) -> Result<Self, digest::InvalidLength> {
        Ok(Self(PhantomData))
    }
}
";

const AES_GCM_SRC: &str = "pub use crypto_common::{InvalidLength, KeyInit};

pub struct Aes256Gcm;

impl KeyInit for Aes256Gcm {
    fn new_from_slice(key: &[u8]) -> Result<Self, InvalidLength> {
        if key.len() == 32 {
            Ok(Self)
        } else {
            Err(InvalidLength)
        }
    }
}
";

const HMAC_APP_SRC: &str = "use crypto_common::KeyInit;

pub fn good_hmac_alias(key: &[u8]) -> hmac::Hmac<()> {
    hmac::Hmac::<()>::new_from_slice(key).unwrap()
}

pub fn good_simple_hmac(key: &[u8]) -> hmac::SimpleHmac<()> {
    hmac::SimpleHmac::<()>::new_from_slice(key).unwrap()
}

pub fn bad_aes_gcm(key: &[u8]) -> aes_gcm::Aes256Gcm {
    aes_gcm::Aes256Gcm::new_from_slice(key).unwrap()
}

pub fn bad_generic<T: KeyInit>(key: &[u8]) -> T {
    T::new_from_slice(key).unwrap()
}
";

const SDK_SRC: &str = "#[derive(Debug)]
pub struct CloseErr(pub u32);

#[derive(Debug)]
pub struct LookupErr(pub String);

impl std::fmt::Display for LookupErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LookupErr {}

pub struct CustomBuf(Vec<u8>);

impl CustomBuf {
    pub fn count(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::ops::Deref for CustomBuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

pub fn always_ok(x: u32) -> Result<u32, ()> {
    Ok(x)
}

pub fn close_handle() -> Result<(), CloseErr> {
    Ok(())
}

pub fn maybe_lookup() -> Result<u32, LookupErr> {
    Ok(1)
}

pub struct Clock;

impl Clock {
    pub fn now() -> Self {
        Self
    }
    pub fn elapsed(&self) -> u64 {
        1
    }
}

pub fn sleep_ms(_ms: u64) {}

pub fn sync_rpc() {}
";

const SDK_APP_SRC: &str = "pub fn use_sdk_infallible(x: u32) -> u32 {
    my_sdk::always_ok(x).unwrap()
}

pub fn use_sdk_buf(buf: &my_sdk::CustomBuf) -> u8 {
    if buf.count() > 0 {
        buf[0]
    } else {
        0
    }
}

pub fn use_sdk_close() {
    let _ = my_sdk::close_handle();
}

pub fn use_sdk_optional() -> u32 {
    my_sdk::maybe_lookup().unwrap_or(0)
}

pub async fn use_sdk_blocking() {
    my_sdk::sync_rpc();
}

#[cfg(test)]
mod tests {
    #[test]
    fn sleeps_with_sdk() {
        my_sdk::sleep_ms(10);
    }

    #[test]
    fn reads_sdk_clock() {
        let start = my_sdk::Clock::now();
        assert!(start.elapsed() < 100);
    }
}
";

const INLINE_MODELS_TOML: &str = r#"[models.panics]
infallible = ["my_sdk::always_ok"]
slice_types = ["my_sdk::CustomBuf"]
len_methods = ["my_sdk::CustomBuf::count"]

[models.silent_error]
normal_err_types = ["my_sdk::CloseErr"]
optional_api = ["my_sdk::maybe_lookup"]

[models.time_in_test]
clocks = ["my_sdk::Clock"]
sleep = ["my_sdk::sleep_ms"]
now = ["my_sdk::Clock::now"]

[models.blocking]
calls = ["my_sdk::sync_rpc"]
"#;

const WORKSPACE_METADATA_MODELS_CARGO: &str = r#"[workspace]
members = ["app"]
resolver = "2"

[workspace.metadata.korsai.models.panics]
infallible = ["my_sdk::always_ok"]
slice_types = ["my_sdk::CustomBuf"]
len_methods = ["my_sdk::CustomBuf::count"]

[workspace.metadata.korsai.models.silent_error]
normal_err_types = ["my_sdk::CloseErr"]
optional_api = ["my_sdk::maybe_lookup"]

[workspace.metadata.korsai.models.time_in_test]
clocks = ["my_sdk::Clock"]
sleep = ["my_sdk::sleep_ms"]
now = ["my_sdk::Clock::now"]

[workspace.metadata.korsai.models.blocking]
calls = ["my_sdk::sync_rpc"]
"#;

const EXTERNAL_DEMO_SRC: &str = "fn trusted_init(x: u32) -> Result<u32, ()> {
    Ok(x)
}

pub fn entry(x: u32) -> u32 {
    trusted_init(x).unwrap()
}
";

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn run_check(root: &Path, flags: &[&str]) -> Result<Report, korsai::Error> {
    let mut args = vec![root.display().to_string(), "--color=never".to_owned()];
    args.extend(flags.iter().map(|&f| f.to_owned()));
    let (_, config): (_, Configuration) = parse(args)?;
    check(&config)
}

fn keys_for(root: &Path, rule: &str) -> BTreeSet<String> {
    let report = run_check(root, &["--only", rule]).unwrap();
    report.diagnostics.into_iter().map(|d| d.key).collect()
}

fn write_hmac_workspace(root: &Path, hmac_version: &str) {
    write_file(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    write_file(
        &root.join("stubs/crypto_common/Cargo.toml"),
        "[package]\nname = \"crypto-common\"\nversion = \"0.1.6\"\nedition = \"2021\"\n",
    );
    write_file(
        &root.join("stubs/crypto_common/src/lib.rs"),
        CRYPTO_COMMON_SRC,
    );
    write_file(
        &root.join("stubs/digest/Cargo.toml"),
        "[package]\nname = \"digest\"\nversion = \"0.10.7\"\nedition = \"2021\"\n\n[dependencies]\ncrypto-common = { path = \"../crypto_common\" }\n",
    );
    write_file(&root.join("stubs/digest/src/lib.rs"), DIGEST_SRC);
    write_file(
        &root.join("stubs/hmac/Cargo.toml"),
        &format!(
            "[package]\nname = \"hmac\"\nversion = \"{hmac_version}\"\nedition = \"2021\"\n\n[dependencies]\ncrypto-common = {{ path = \"../crypto_common\" }}\ndigest = {{ path = \"../digest\" }}\n"
        ),
    );
    write_file(&root.join("stubs/hmac/src/lib.rs"), HMAC_SRC);
    write_file(
        &root.join("stubs/aes_gcm/Cargo.toml"),
        "[package]\nname = \"aes-gcm\"\nversion = \"0.10.3\"\nedition = \"2021\"\n\n[dependencies]\ncrypto-common = { path = \"../crypto_common\" }\n",
    );
    write_file(&root.join("stubs/aes_gcm/src/lib.rs"), AES_GCM_SRC);
    write_file(
        &root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncrypto-common = { path = \"../stubs/crypto_common\" }\nhmac = { path = \"../stubs/hmac\" }\naes-gcm = { path = \"../stubs/aes_gcm\" }\n",
    );
    write_file(&root.join("app/src/lib.rs"), HMAC_APP_SRC);
}

#[test]
fn builtin_hmac_trait_method_on_concrete_self_and_version_gating() {
    let root = super::scratch("models-hmac");
    write_hmac_workspace(&root, "0.12.1");

    // 1. Auto-activated `hmac` 0.12.1 preset suppresses Hmac (type alias -> CoreWrapper<HmacCore>)
    //    and SimpleHmac, while Aes256Gcm and generic T: KeyInit still flag.
    assert_eq!(
        keys_for(&root, "panic-reachable-from-pub"),
        BTreeSet::from(["app::bad_aes_gcm".to_owned(), "app::bad_generic".to_owned(),])
    );

    // 2. Opting out via `disable_models = ["hmac"]` re-enables findings on Hmac/SimpleHmac
    //    immediately (also verifying cache invalidation on korsai.toml change).
    write_file(&root.join("korsai.toml"), "disable_models = [\"hmac\"]\n");
    assert_eq!(
        keys_for(&root, "panic-reachable-from-pub"),
        BTreeSet::from([
            "app::bad_aes_gcm".to_owned(),
            "app::bad_generic".to_owned(),
            "app::good_hmac_alias".to_owned(),
            "app::good_simple_hmac".to_owned(),
        ])
    );

    // 3. Removing `korsai.toml` and bumping `hmac` to 0.13.0 disables the preset via semver range
    //    `>=0.11, <0.13`.
    fs::remove_file(root.join("korsai.toml")).unwrap();
    write_file(
        &root.join("stubs/hmac/Cargo.toml"),
        "[package]\nname = \"hmac\"\nversion = \"0.13.0\"\nedition = \"2021\"\n\n[dependencies]\ncrypto-common = { path = \"../crypto_common\" }\ndigest = { path = \"../digest\" }\n",
    );
    assert_eq!(
        keys_for(&root, "panic-reachable-from-pub"),
        BTreeSet::from([
            "app::bad_aes_gcm".to_owned(),
            "app::bad_generic".to_owned(),
            "app::good_hmac_alias".to_owned(),
            "app::good_simple_hmac".to_owned(),
        ])
    );
}

fn write_sdk_workspace(root: &Path) {
    write_file(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    write_file(
        &root.join("sdk/Cargo.toml"),
        "[package]\nname = \"my-sdk\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&root.join("sdk/src/lib.rs"), SDK_SRC);
    write_file(
        &root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmy-sdk = { path = \"../sdk\" }\n",
    );
    write_file(&root.join("app/src/lib.rs"), SDK_APP_SRC);
}

fn assert_sdk_modeled(root: &Path) {
    assert_eq!(keys_for(root, "panic-reachable-from-pub"), BTreeSet::new());
    assert_eq!(keys_for(root, "silent-error"), BTreeSet::new());
    assert_eq!(
        keys_for(root, "time-in-test"),
        BTreeSet::from([
            "app::tests::reads_sdk_clock".to_owned(),
            "app::tests::sleeps_with_sdk".to_owned(),
        ])
    );
    assert_eq!(
        keys_for(root, "blocking-in-async"),
        BTreeSet::from(["app::use_sdk_blocking".to_owned()])
    );
}

#[test]
fn inline_models_in_korsai_toml_and_workspace_metadata() {
    let root = super::scratch("models-inline");
    write_sdk_workspace(&root);

    // Baseline without `[models]`:
    assert_eq!(
        keys_for(&root, "panic-reachable-from-pub"),
        BTreeSet::from([
            "app::use_sdk_buf".to_owned(),
            "app::use_sdk_infallible".to_owned(),
        ])
    );
    assert_eq!(
        keys_for(&root, "silent-error"),
        BTreeSet::from([
            "app::use_sdk_close".to_owned(),
            "app::use_sdk_optional".to_owned(),
        ])
    );
    assert_eq!(keys_for(&root, "time-in-test"), BTreeSet::new());
    assert_eq!(keys_for(&root, "blocking-in-async"), BTreeSet::new());

    // Configure inline `[models]` via `korsai.toml`:
    write_file(&root.join("korsai.toml"), INLINE_MODELS_TOML);
    assert_sdk_modeled(&root);

    // Move the exact same `[models]` config into `[workspace.metadata.korsai]` in `Cargo.toml`:
    fs::remove_file(root.join("korsai.toml")).unwrap();
    write_file(&root.join("Cargo.toml"), WORKSPACE_METADATA_MODELS_CARGO);
    assert_sdk_modeled(&root);
}

#[test]
fn external_model_file_invalidates_cache_and_reports_errors() {
    let root = super::scratch("models-external-cache");
    write_file(
        &root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write_file(&root.join("src/lib.rs"), EXTERNAL_DEMO_SRC);
    write_file(
        &root.join("korsai.toml"),
        "models = [\"custom-models.toml\"]\n",
    );
    write_file(
        &root.join("custom-models.toml"),
        "[panics]\ninfallible = [\"demo::trusted_init\"]\n",
    );

    // Run 1: external model marks `demo::trusted_init` as infallible -> clean.
    assert_eq!(keys_for(&root, "panic-reachable-from-pub"), BTreeSet::new());

    // Run 2: edit ONLY `custom-models.toml` without touching `src/lib.rs`.
    // `KORSAI_MODELS_HASH` must invalidate the cached facts so the finding appears immediately.
    write_file(
        &root.join("custom-models.toml"),
        "[panics]\ninfallible = []\n",
    );
    assert_eq!(
        keys_for(&root, "panic-reachable-from-pub"),
        BTreeSet::from(["demo::entry".to_owned()])
    );

    // Malformed model file returns a clear error.
    write_file(
        &root.join("custom-models.toml"),
        "[panics]\nunknown_option = [\"demo::trusted_init\"]\n",
    );
    let err = run_check(&root, &["--only", "panic-reachable-from-pub"]).unwrap_err();
    assert!(
        err.to_string().contains("unknown field"),
        "expected unknown field error, got: {err}"
    );

    // Missing model file returns a clear error.
    fs::remove_file(root.join("custom-models.toml")).unwrap();
    let err = run_check(&root, &["--only", "panic-reachable-from-pub"]).unwrap_err();
    assert!(
        err.to_string().contains("cannot read model file"),
        "expected missing file error, got: {err}"
    );
}

const GPUI_SRC: &str = "pub mod app {
    pub mod entity_map {
        #[derive(Debug)]
        pub struct Released;

        pub struct WeakEntity<T>(pub Option<T>);

        impl<T> WeakEntity<T> {
            pub fn update<R>(&mut self, update: impl FnOnce(&mut T) -> R) -> Result<R, Released> {
                self.0.as_mut().map(update).ok_or(Released)
            }
        }
    }
}

pub mod executor {
    pub struct Task<R>(pub Option<R>);

    pub struct BackgroundExecutor;

    impl BackgroundExecutor {
        pub fn spawn<R>(&self, _future: impl core::future::Future<Output = R> + Send + 'static) -> Task<R> {
            Task(None)
        }
    }
}

pub use app::entity_map::WeakEntity;
pub use executor::{BackgroundExecutor, Task};
";

const GPUI_APP_SRC: &str = r#"pub fn update_released(entity: &mut gpui::WeakEntity<u32>) {
    let _ = entity.update(|count| *count += 1);
}

pub fn remove_marker() {
    let _ = std::fs::remove_file("marker");
}

pub fn read_off_the_window_thread(executor: &gpui::BackgroundExecutor) -> gpui::Task<usize> {
    executor.spawn(async move { std::fs::read("data").map_or(0, |bytes| bytes.len()) })
}

pub async fn read_on_the_window_thread() -> usize {
    std::fs::read("data").map_or(0, |bytes| bytes.len())
}
"#;

#[test]
fn gpui_released_entities_and_background_executor() {
    let root = super::scratch("models-gpui");
    write_file(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    write_file(
        &root.join("stubs/gpui/Cargo.toml"),
        "[package]\nname = \"gpui\"\nversion = \"0.3.0\"\nedition = \"2021\"\n",
    );
    write_file(&root.join("stubs/gpui/src/lib.rs"), GPUI_SRC);
    write_file(
        &root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ngpui = { path = \"../stubs/gpui\" }\n",
    );
    write_file(&root.join("app/src/lib.rs"), GPUI_APP_SRC);

    assert_eq!(
        keys_for(&root, "silent-error"),
        BTreeSet::from(["app::remove_marker".to_owned()])
    );
    assert_eq!(
        keys_for(&root, "blocking-in-async"),
        BTreeSet::from(["app::read_on_the_window_thread".to_owned()])
    );

    write_file(&root.join("korsai.toml"), "disable_models = [\"gpui\"]\n");
    assert_eq!(
        keys_for(&root, "silent-error"),
        BTreeSet::from([
            "app::remove_marker".to_owned(),
            "app::update_released".to_owned(),
        ])
    );
}

/// Every `[workspace.metadata.korsai]` table that the README shows is one that korsai reads.
#[test]
fn readme_settings_are_accepted() {
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"))
        .unwrap()
        // A checkout on Windows may have other line ends.
        .replace("\r\n", "\n");
    let settings: Vec<&str> = readme
        .split("```toml\n")
        .skip(1)
        .filter_map(|block| block.split("```").next())
        .filter(|block| block.contains("[workspace.metadata.korsai"))
        .collect();
    assert_eq!(settings.len(), 2);
    let root = super::scratch("readme-settings");
    write_file(
        &root.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n{}",
            settings.concat()
        ),
    );
    write_file(&root.join("src/lib.rs"), EXTERNAL_DEMO_SRC);
    write_file(
        &root.join("korsai-models/my-ffi.toml"),
        "[blocking]\ncalls = [\"my_ffi::read\"]\n",
    );
    run_check(&root, &[]).unwrap();
}
