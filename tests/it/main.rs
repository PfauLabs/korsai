use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use korsai::{Configuration, run};

const _: &str = env!("CARGO_BIN_EXE_korsai-driver");

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Case<'a> {
    fixture: &'a str,
    variant: Option<&'a str>,
    expected: &'a [&'a str],
}

const fn case<'a>(fixture: &'a str, variant: Option<&'a str>, expected: &'a [&'a str]) -> Case<'a> {
    Case {
        fixture,
        variant,
        expected,
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            if entry.file_name() != "target" {
                copy(&entry.path(), &target);
            }
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Directories to delete when the thread ends. The test harness runs each test on its own thread.
struct Scratch(Vec<PathBuf>);

impl Drop for Scratch {
    fn drop(&mut self) {
        for dir in &self.0 {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = const { RefCell::new(Scratch(Vec::new())) };
}

/// An empty directory that is deleted when the test ends.
fn scratch(name: &str) -> PathBuf {
    let at = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}-{at}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    SCRATCH.with_borrow_mut(|scratch| scratch.0.push(dir.clone()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn workspace(fixture: &str, variant: Option<&str>) -> PathBuf {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let scratch = scratch(fixture);
    copy(&tests.join("fixtures").join(fixture), &scratch);
    if let Some(variant) = variant {
        copy(
            &tests.join("variants").join(fixture).join(variant),
            &scratch,
        );
    }
    scratch
}

fn keys(root: PathBuf) -> BTreeSet<String> {
    configured_keys(&Configuration {
        root,
        ..Configuration::default()
    })
}

fn diagnostics(root: PathBuf) -> Vec<korsai::Diagnostic> {
    run(&Configuration {
        root,
        ..Configuration::default()
    })
    .unwrap()
}

fn check(cases: &[Case<'_>]) {
    let mut failures = Vec::new();
    for case in cases {
        let found = keys(workspace(case.fixture, case.variant));
        let expected: BTreeSet<String> = case.expected.iter().map(|&key| key.to_owned()).collect();
        if found != expected {
            failures.push(format!(
                "{}/{}: expected {expected:?}, found {found:?}",
                case.fixture,
                case.variant.unwrap_or("")
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const RUN_QUEUE: &[&str] = &[
    "field-leak runqueue::queue::ring::RunQueue::head",
    "field-leak runqueue::queue::ring::RunQueue::items",
];

fn keys_of(found: &[korsai::Diagnostic]) -> BTreeSet<&str> {
    found
        .iter()
        .map(|diagnostic| diagnostic.key.as_str())
        .collect()
}

#[test]
fn repeated_logic_finds_code_that_was_copied_and_changed() {
    let found = reports(workspace("repeated_logic", None), "repeated-logic");
    assert_eq!(
        keys_of(&found),
        BTreeSet::from([
            "app::shared::above,app::shared::below",
            "app::shared::area,app::shared::area_moved",
            "app::shared::days,app::shared::hours,app::shared::minutes",
            "app::shared::greeting,app::shared::initials,app::shared::tail",
            "app::shared::Post::first_long<-app::shared::Post::shout",
            "app::shared::weighted,util::weighted",
            "util::slug<-app::shared::publish",
        ])
    );
    for diagnostic in &found {
        assert_finding_quality(diagnostic);
    }
    let family = report(
        &found,
        "app::shared::days,app::shared::hours,app::shared::minutes",
    );
    assert!(
        family
            .evidence
            .iter()
            .any(|line| line.ends_with("has `'h'` for `'m'`, `3600` for `60`")),
        "{:?}",
        family.evidence
    );
    assert!(
        family
            .fix
            .contains("with a `char` for `'m'` / `'h'` and a `u64` for `60` / `3600`"),
        "{}",
        family.fix
    );
    assert_eq!(
        report(&found, "util::slug<-app::shared::publish").fix,
        "call `slug(&post.title)`"
    );
    let block = report(
        &found,
        "app::shared::greeting,app::shared::initials,app::shared::tail",
    );
    assert!(
        block
            .evidence
            .iter()
            .any(|line| line.ends_with("`app::shared::tail` has `3` for `8`")),
        "{:?}",
        block.evidence
    );
    assert!(
        block.fix.contains("takes `env`, returns `short`"),
        "{}",
        block.fix
    );
}

/// Exact copies belong to `duplicate-body`: the other rule does not say it again.
#[test]
fn duplicate_body_finds_copies_in_one_package() {
    let found = reports(workspace("repeated_logic", None), "duplicate-body");
    assert_eq!(
        keys_of(&found),
        BTreeSet::from([
            "app::shared::copied::disguised,app::shared::copied::plain",
            "app::shared::copied::single,app::shared::copied::unit",
        ])
    );
    for diagnostic in &found {
        assert_finding_quality(diagnostic);
    }
    let copies = report(
        &found,
        "app::shared::copied::single,app::shared::copied::unit",
    );
    assert!(
        copies.fix.contains("in `app::shared::copied`"),
        "{}",
        copies.fix
    );
}

/// Code that runs in another order, or whose call may run another body, is other code.
#[test]
fn repeated_logic_knows_when_the_order_counts() {
    let found = reports(workspace("repeated_logic_order", None), "repeated-logic");
    assert_eq!(
        keys_of(&found),
        BTreeSet::from([
            "order::args::add_up<-order::args::add_up_copied",
            "order::args::both_doubled,order::args::both_moved",
            "order::args::cut,order::args::cut_mixed,order::args::cut_product",
            "order::args::cut<-order::args::cut_product",
            "order::args::cut_long,order::args::cut_mixed",
            "order::args::mark_all<-order::args::mark_quotes",
            "order::args::over<-order::args::over_low",
            "order::args::show<-order::args::show_wide",
            "order::args::steps_f,order::args::steps_g",
            "order::args::weigh_named,order::args::weigh_written",
            "order::calls::c02,order::calls::c03,order::calls::times",
            "order::calls::c04,order::calls::maybe",
            "order::calls::maybe<-order::calls::c05",
            "order::calls::two<-order::calls::c06",
            "order::dispatch::<Loud as Pack>::full,order::dispatch::Own::title,order::dispatch::Pack::shout,order::dispatch::title_gen,order::dispatch::title_of",
            "order::dispatch::Pack::full<-order::dispatch::<Again as Pack>::full",
            "order::dispatch::is_complete,order::dispatch::is_flat",
            "order::dispatch::Pack::full<-order::dispatch::Hides::title",
            "order::dispatch::Pack::full<-order::dispatch::Plain::title",
            // These name what differs, or leave it out of the block.
            "order::order::Queue::n16_x,order::order::Queue::n16_y",
            "order::more::Node::d01_y,order::more::Node::s02_x,order::more::Node::s02_y",
            "order::kept::Store::get<-order::kept::Store::editor",
            "order::kept::dependencies<-order::kept::total",
            "order::kept::fingerprint,order::kept::hex",
            "order::more::d08_x,order::more::d08_y",
            "order::more::d09_x,order::more::d09_y",
            "order::more::d11_x,order::more::d11_y",
            "order::more::d15_x,order::more::d15_y",
            "order::reach::<First as Goal>::goes_on,order::reach::<Second as Goal>::goes_on",
            "order::reach::<First as Goal>::ready<-order::reach::<First as Goal>::goes_on,order::reach::<Second as Goal>::goes_on",
            "order::reach::Area::area,order::reach::Wrap::again",
            "order::reach::Mail::send,order::reach::Mail::send_again",
            "order::reach::Area::area<-order::reach::<Rough as LoudArea>::area,order::reach::Raw::twice",
            "order::reach::goes_on,order::reach::halve",
            "order::reach::halve<-order::reach::lets_go",
            "order::reach::report,order::reach::shown",
            "order::reach::report,order::reach::widest",
            "order::reach::weigh,order::reach::weigh_names",
            "order::reach::weigh<-order::reach::weigh_chars",
            "order::order::n10_x,order::order::n10_y",
            "order::order::n18_x,order::order::n18_y",
            "order::same::p01_x,order::same::p01_y",
            "order::same::p02_x,order::same::p02_y",
            "order::same::p03_x,order::same::p03_y",
            "order::same::p04_x,order::same::p04_y",
            "order::same::p06_y<-order::same::p06_x",
            "order::same::p07_x,order::same::p07_y",
            "order::types::name_of_blend,order::types::name_of_mix",
        ])
    );
    for diagnostic in &found {
        assert_finding_quality(diagnostic);
    }
    let fix = |key: &str| report(&found, key).fix.as_str();
    assert_eq!(
        fix("order::dispatch::Pack::full<-order::dispatch::Plain::title"),
        "call `self.full()`"
    );
    // `parsed` has no value before the block, and a function cannot return a borrow of it.
    assert_eq!(
        fix("order::more::d15_x,order::more::d15_y"),
        "extract the block into a function in `order::more` that takes `text`, returns `parsed` and passes the early return on as an `Option` or a `Result`, and call it from both"
    );
    // `Raw` has two traits with an `area`, and so has `Rough`, which needs both.
    assert_eq!(
        fix(
            "order::reach::Area::area<-order::reach::<Rough as LoudArea>::area,order::reach::Raw::twice"
        ),
        "call `Area::area(self)`"
    );
    // `Hides` has a `full` of its own.
    assert_eq!(
        fix("order::dispatch::Pack::full<-order::dispatch::Hides::title"),
        "call `Pack::full(self)`"
    );
    assert_eq!(
        fix("order::dispatch::Pack::full<-order::dispatch::<Again as Pack>::full"),
        "delete `order::dispatch::<Again as Pack>::full`: the default method of the trait does the same"
    );
    // `Second` has no `First` to call `ready` on.
    assert_eq!(
        fix(
            "order::reach::<First as Goal>::ready<-order::reach::<First as Goal>::goes_on,order::reach::<Second as Goal>::goes_on"
        ),
        "write the code once, as a function in `order::reach`, and call it from each: `ready` asks for more than the code needs"
    );
}

/// A fix writes a call out only with arguments that say what the code does now.
#[test]
fn repeated_logic_writes_out_the_calls_it_is_sure_of() {
    let found = reports(workspace("repeated_logic_order", None), "repeated-logic");
    let fix = |key: &str| report(&found, key).fix.as_str();
    assert_eq!(
        fix("order::args::show<-order::args::show_wide"),
        r#"call `show("a  b", n)`"#
    );
    assert_eq!(
        fix("order::args::cut<-order::args::cut_product"),
        "call `order::args::cut`"
    );
    assert_eq!(
        fix("order::args::mark_all<-order::args::mark_quotes"),
        r"call `mark_all(list, b'\'')`"
    );
    assert_eq!(
        fix("order::args::over<-order::args::over_low"),
        "call `order::args::over`"
    );
    // The facts do not say how the type of `collect` was written.
    assert_eq!(
        fix("order::args::add_up<-order::args::add_up_copied"),
        "call `order::args::add_up`"
    );
    assert_eq!(
        fix("order::args::steps_f,order::args::steps_g"),
        "write the code once, as a function in `order::args` with a function or closure for `f` / `g` and a function or closure for `f` / `g`, and call it from both"
    );
    assert!(
        fix("order::args::weigh_named,order::args::weigh_written")
            .contains("`add` / `|a, b, c| (a + b) * c`")
    );
    let evidence = &report(
        &found,
        "order::args::cut,order::args::cut_mixed,order::args::cut_product",
    )
    .evidence;
    assert!(
        evidence.iter().any(|line| line.contains("`(a + b) * a`")),
        "{evidence:?}"
    );
    // One closure serves both places.
    assert_eq!(
        fix("order::args::both_doubled,order::args::both_moved"),
        "write the code once, as a function in `order::args` with a function or closure for `(x * 2).pow(2)` / `x.rotate_left(3)`, and call it from both"
    );
}

/// Each module has functions that look alike, where a shared one would not compile or do something
/// else; what is found is what one function can serve.
#[test]
fn repeated_logic_offers_only_what_compiles() {
    let root = workspace("repeated_logic_limits", None);
    let copies = reports(root.clone(), "duplicate-body");
    assert_eq!(
        keys_of(&copies),
        BTreeSet::from([
            "limits::calls::lifetimes::View::shows_much,limits::calls::lifetimes::has_much",
            "limits::groups::two_cfgs::a1,limits::groups::two_cfgs::a2",
            "limits::groups::two_cfgs::b1,limits::groups::two_cfgs::b2",
        ])
    );
    let mut found = reports(root, "repeated-logic");
    found.retain(|diagnostic| !is_of_blocks_or_calls(diagnostic));
    assert_eq!(
        keys_of(&found),
        BTreeSet::from([
            "limits::groups::expression::f1,limits::groups::expression::f2",
            "limits::groups::name::f1,limits::groups::name::f2",
            "limits::groups::one_async::a_async,limits::groups::one_async::b_async",
            "limits::groups::one_async::a_async,limits::groups::one_async::c_sync",
            "limits::groups::order_of_params::f1,limits::groups::order_of_params::f2",
            "limits::groups::range::char_a,limits::groups::range::char_b",
            "limits::groups::range::char_a,limits::groups::range::classify_a",
            "limits::groups::range::classify_a,limits::groups::range::classify_b",
            "limits::groups::range::ptr_a,limits::groups::range::ptr_b",
            "limits::groups::receiver::Post::first_long<-limits::groups::receiver::shout",
            "limits::groups::twice::block_a,limits::groups::twice::block_b",
            "limits::groups::twice::fam1,limits::groups::twice::fam2,limits::groups::twice::fam3",
            "limits::groups::versions::raw::parse,limits::groups::versions::v1::parse",
            "limits::order::chain::f1,limits::order::chain::f2",
            "limits::order::let_else::f1,limits::order::let_else::f2",
            "limits::values::awaited::helper<-limits::values::awaited::host",
            "limits::values::each_round::fill_a,limits::values::each_round::fill_b",
            "limits::values::lent_twice::helper,limits::values::lent_twice::host",
            "limits::values::pushed::alpha,limits::values::pushed::beta",
            "limits::values::stale::run_a,limits::values::stale::run_b",
            "limits::values::token::helper<-limits::values::in_closure::helper,limits::values::in_closure::host,limits::values::token::host",
            "limits::values::two_types::publish,limits::values::two_types::slug_owned",
        ])
    );
    let fix = |key: &str| report(&found, key).fix.as_str();
    assert_eq!(
        fix("limits::groups::receiver::Post::first_long<-limits::groups::receiver::shout"),
        "call `(*p).first_long(least)`"
    );
    for (key, part) in [
        (
            "limits::groups::twice::block_a,limits::groups::twice::block_b",
            "takes `limit`, `bonus`",
        ),
        (
            "limits::groups::range::classify_a,limits::groups::range::classify_b",
            "`0..=9 => out += 7`",
        ),
        (
            "limits::values::two_types::publish,limits::values::two_types::slug_owned",
            "a `&str` for `title`",
        ),
        (
            "limits::values::each_round::fill_a,limits::values::each_round::fill_b",
            "a function or closure for `Token(1)`",
        ),
        (
            "limits::values::awaited::helper<-limits::values::awaited::host",
            "`helper(n).await`",
        ),
        (
            "limits::values::stale::run_a,limits::values::stale::run_b",
            "a function or closure for `p.a`",
        ),
    ] {
        assert!(fix(key).contains(part), "{}", fix(key));
    }
}

fn is_of_blocks_or_calls(diagnostic: &korsai::Diagnostic) -> bool {
    ["limits::blocks", "limits::calls"]
        .iter()
        .any(|module| diagnostic.key.starts_with(module))
}

/// The parts of functions that can become a function, and calls that may need one.
#[test]
fn repeated_logic_words_what_to_write_once() {
    let mut found = reports(workspace("repeated_logic_limits", None), "repeated-logic");
    found.retain(is_of_blocks_or_calls);
    assert_eq!(
        keys_of(&found),
        BTreeSet::from([
            "limits::blocks::lent_with_owner::Game::pick_up,limits::blocks::lent_with_owner::Game::push",
            "limits::blocks::long::listed,limits::blocks::long::mixed",
            "limits::blocks::next_list::counted,limits::blocks::next_list::sorted",
            "limits::blocks::two_partners::least,limits::blocks::two_partners::more,limits::blocks::two_partners::most",
            "limits::blocks::two_partners::more,limits::blocks::two_partners::most",
            "limits::calls::in_order::tag<-limits::calls::in_order::same_order",
            "limits::calls::lifetimes::read_in<-limits::calls::lifetimes::read_here",
            "limits::calls::pointers::<Place as Drop>::drop,limits::calls::pointers::Shared::give_back",
            "limits::calls::tests_of_types::with_int,limits::calls::tests_of_types::with_text",
            "limits::calls::tied_to_self::View::covers<-limits::calls::tied_to_self::covered",
            "limits::calls::tied_to_self::View::rank,limits::calls::tied_to_self::ranked",
            "limits::calls::tied_to_self::longest_in<-limits::calls::tied_to_self::View::longest",
            "limits::calls::tied_to_self::ranked<-limits::calls::tied_to_self::ranked_and_shown",
            "limits::calls::tied_to_self::scored<-limits::calls::tied_to_self::View::score",
            "limits::calls::tied_to_self::shortened<-limits::calls::tied_to_self::View::shorten",
            "limits::calls::tied_to_self::weighed<-limits::calls::tied_to_self::Last::weigh",
            "limits::calls::unused::Fade::start<-limits::calls::unused::Fade::stop",
        ])
    );
    let fix = |key: &str| report(&found, key).fix.as_str();
    assert_eq!(
        fix("limits::calls::unused::Fade::start<-limits::calls::unused::Fade::stop"),
        "write the code once, as a function in `Fade`, and call it from both: `start` asks for more than the code needs"
    );
    assert_eq!(
        fix("limits::calls::lifetimes::read_in<-limits::calls::lifetimes::read_here"),
        r#"call `read_in("here/", names)`"#
    );
    for (key, part) in [
        (
            "limits::blocks::lent_with_owner::Game::pick_up,limits::blocks::lent_with_owner::Game::push",
            "that takes `cart`, `mob`, and",
        ),
        (
            "limits::blocks::next_list::counted,limits::blocks::next_list::sorted",
            "that takes `names`, `by`, and",
        ),
        (
            "limits::calls::pointers::<Place as Drop>::drop,limits::calls::pointers::Shared::give_back",
            "takes `key` with a `&Mutex<HashMap<u32, u32, RandomState>>` for `self.places`",
        ),
        (
            "limits::calls::tests_of_types::with_int,limits::calls::tests_of_types::with_text",
            "a function or closure for `*value.text == *text` / `value.int == Option::Some(int)`",
        ),
    ] {
        assert!(fix(key).contains(part), "{}", fix(key));
    }
}

/// Who can call whom: over packages, targets, `cfg`s, and methods of other types.
#[test]
fn clones_name_only_functions_in_reach() {
    let root = workspace("repeated_logic_reach", None);
    let copies = reports(root.clone(), "duplicate-body");
    assert_eq!(
        keys_of(&copies),
        BTreeSet::from([
            "app::<Local as Work>::run,dep::<Secret as Work>::run",
            "app::Local::count,dep::Secret::count",
            "app::build-script:build_script_build::split_env,dep::split_items",
            "app::compute,dep::compute",
            "app::norm,macros::norm",
            "app::pack,dep::pack",
        ])
    );
    // None of the copies in `dep` or `macros` can stand in for the one in `app`.
    for diagnostic in &copies {
        assert!(
            diagnostic
                .fix
                .contains("in a crate that all of their packages can depend on"),
            "{}",
            diagnostic.fix
        );
    }
    assert_eq!(
        keys_of(&reports(root, "repeated-logic")),
        BTreeSet::from([
            // Two pairs: no crate has both `dep` and `other` below it.
            "app::calc,dep::calc",
            "app::calc,other::calc",
            // Only a function without the feature of `dep` would do.
            "app::starts,dep::with_tls",
        ])
    );
}

/// The library and the binary of a package can have the same name, and items of one name in it.
#[test]
fn clones_know_the_target_and_the_cfg_of_each_function() {
    let root = workspace("repeated_logic_targets", None);
    let copies = reports(root.clone(), "duplicate-body");
    assert_eq!(
        keys_of(&copies),
        BTreeSet::from([
            "tool::bin:tool::same_too,tool::same",
            "tool::first,tool::first_again",
        ])
    );
    let found = reports(root, "repeated-logic");
    assert_eq!(
        keys_of(&found),
        BTreeSet::from([
            // `one` has an exact copy of `score`, and `two` has both functions too.
            "tool::bin:three::score,tool::bin:three::score_low",
            // Two types of one name.
            "tool::bin:tool::counted_too,tool::counted",
            "tool::bin:tool::held_too,tool::held",
            "tool::bin:tool::only_here,tool::sum_odd",
            // A binary can call its library.
            "tool::halved<-tool::bin:tool::halved_here",
            "util::sum_even<-far::shown",
        ])
    );
    assert_eq!(
        report(&found, "util::sum_even<-far::shown").fix,
        "call `sum_even(items)` (depend on `util` directly first)"
    );
}

#[test]
fn duplicate_body_keeps_the_copy_that_takes_the_most() {
    let found = reports(workspace("repeated_logic_order", None), "duplicate-body");
    let fixes: BTreeSet<&str> = found
        .iter()
        .map(|diagnostic| diagnostic.fix.as_str())
        .collect();
    assert_eq!(
        fixes,
        BTreeSet::from([
            "keep one of `order::kept::Vector::add_vector`, `order::kept::add` in `order::kept`, and call it from the others",
            "keep one of `order::types::mix`, `order::types::blend` in `order::types`, and call it from the others",
            "keep one of `order::types::flush_file`, `order::types::flush_folder` in `order::types`, and call it from the others",
            "keep `order::types::count_values`, whose bounds ask for the least, in `order::types`, and call it from the others",
            "keep `order::types::show_any`, whose bounds ask for the least, in `order::types`, and call it from the others",
            "keep one of `order::types::join_shown`, `order::types::join_named` in `order::types`, with bounds that all callers meet, and call it from the others",
        ])
    );
}

#[test]
fn field_leak() {
    check(&[
        case("field_leak", None, RUN_QUEUE),
        case("field_leak", Some("getters"), RUN_QUEUE),
        case("field_leak", Some("let_getters"), RUN_QUEUE),
        case("field_leak", Some("pasted"), RUN_QUEUE),
        case("field_leak", Some("tuple_getter"), RUN_QUEUE),
        case("field_leak", Some("all_pub"), &[]),
        case("field_leak", Some("lent_read"), &[]),
        case("field_leak", Some("passed_on"), &[]),
        case("field_leak", Some("read"), &[]),
        case("field_leak", Some("real"), &[]),
    ]);
}

#[test]
fn field_leak_shapes() {
    check(&[
        case(
            "small_types",
            None,
            &[
                "panic-reachable-from-pub logstats::stats::tally::Tally::busiest",
                "panic-reachable-from-pub logstats::stats::tally::Tally::count",
                "panic-reachable-from-pub logstats::stats::tally::Tally::record",
            ],
        ),
        case("slice_getters", None, &["field-leak fx::q::Q::tag"]),
        case(
            "slice_receivers",
            None,
            &[
                "field-leak fx::q::Q::count",
                "field-leak fx::q::Q::inner",
                "field-leak fx::q::Q::items",
                "field-leak fx::q::Q::tag",
                "panic-reachable-from-pub fx::user::by_slice",
            ],
        ),
        case(
            "destructured_fields",
            None,
            &[
                "field-leak fx::q::Q::count",
                "field-leak fx::q::Q::flag",
                "field-leak fx::q::Q::inner",
                "field-leak fx::q::Q::items",
                "field-leak fx::q::Q::log",
                "field-leak fx::q::Q::tag",
            ],
        ),
        case(
            "external_receiver",
            None,
            &["field-leak a::q::Q::len", "field-leak a::q::Q::tag"],
        ),
        case(
            "setter",
            None,
            &["field-leak setter::guard::MoveGuard::ticks"],
        ),
        case("two_crates", Some("getter_across"), &[]),
        case(
            "macros",
            None,
            &[
                "field-leak macros::queue::Queue::items",
                "field-leak macros::queue::Queue::spare",
                "panic-reachable-from-pub macros::check::verify",
            ],
        ),
    ]);
}

#[test]
fn field_leak_reads() {
    check(&[case(
        "field_leak_reads",
        None,
        &[
            "field-leak reads::volume::Volume::pool",
            "needless-clone reads::user::by_resource frame.hosts()",
        ],
    )]);
}

#[test]
fn included_files() {
    check(&[
        case(
            "included_module",
            None,
            &["field-leak flags::flags::Flags::names"],
        ),
        case(
            "included_root",
            None,
            &["field-leak wt::cli::Args::verbose"],
        ),
        case(
            "included_root",
            Some("renamed"),
            &["field-leak wt::cli::Args::verbose"],
        ),
    ]);
}

/// Build script output `include!`d from `OUT_DIR` is generated: nothing in it is reported, but
/// what it calls stays used. A hand-written `include!`d file holding only a `pub use` is
/// reported at that `pub use`.
#[test]
fn build_script_output() {
    let found = diagnostics(workspace("generated_out_dir", None));
    assert_eq!(
        keyed(&found),
        BTreeSet::from([
            "shim-reexport facade::Window".to_owned(),
            "silent-error facade::cleanup".to_owned(),
        ])
    );
    let window = found
        .iter()
        .find(|diagnostic| diagnostic.key == "facade::Window")
        .and_then(|diagnostic| diagnostic.location.as_ref())
        .unwrap();
    assert_eq!(
        (window.file.as_str(), window.line),
        ("facade/src/written.rs", 1)
    );
}

#[test]
fn xtask_package_is_skipped() {
    check(&[
        case("xtask_skipped", None, &["silent-error lib::clean"]),
        case(
            "xtask_skipped",
            Some("included"),
            &[
                "bool-literal-argument xtask::dist::run(release)",
                "silent-error lib::clean",
                "silent-error xtask::dist::run",
                "stringly-error xtask::dist::run",
            ],
        ),
    ]);
}

#[test]
fn module_cycle() {
    check(&[
        case(
            "module_cycle",
            None,
            &["module-cycle net::kinds,net::socket"],
        ),
        case(
            "module_cycle",
            Some("reexported"),
            &["module-cycle net::kinds,net::socket"],
        ),
        case(
            "module_cycle",
            Some("relayed"),
            &["module-cycle net::kinds,net::limits,net::socket"],
        ),
        case("module_cycle", Some("moved"), &[]),
        case("module_cycle", Some("for_tests"), &[]),
        case("module_cycle", Some("generated"), &[]),
        case(
            "module_cycle",
            Some("half_generated"),
            &["module-cycle net::kinds,net::socket"],
        ),
        case(
            "implicit_members",
            None,
            &[
                "module-cycle deep::left,deep::right",
                "module-cycle inner::left,inner::right",
                "module-cycle shared::left,shared::right",
            ],
        ),
        case(
            "requested_features",
            None,
            &["module-cycle a::p,a::q", "module-cycle a::x,a::y"],
        ),
        case("two_crates", None, &[]),
        case("two_crates", Some("foreign_impl"), &[]),
        case("foreign_macro", None, &[]),
        case("clean", None, &[]),
    ]);
}

#[test]
fn module_cycle_follows_cfg() {
    let mut expected =
        BTreeSet::from(["module-cycle gated::metrics::counter,gated::metrics::sink".to_owned()]);
    if cfg!(any(windows, target_arch = "aarch64")) {
        expected.insert("module-cycle gated::console::handle,gated::console::modes".to_owned());
    }
    assert_eq!(keys(workspace("gated", None)), expected);
}

const TASKS_AND_TIMERS: &str = "tangle boot::kernel::tasks::Tasks,boot::kernel::timers::Timers";
const KERNEL_CYCLE: &str = "module-cycle boot::kernel::tasks,boot::kernel::timers";

#[test]
fn tangle() {
    check(&[
        case("tangle", None, &[KERNEL_CYCLE, TASKS_AND_TIMERS]),
        case(
            "tangle",
            Some("impl_moved"),
            &[
                TASKS_AND_TIMERS,
                "impl-away-from-type boot::kernel::tasks::impl Timers",
            ],
        ),
        case(
            "tangle",
            Some("lifted"),
            &["tangle boot::kernel::Tasks,boot::kernel::timers::Timers"],
        ),
        case("tangle", Some("lifted_untied"), &[]),
        case("tangle", Some("merged"), &[]),
        case("tangle", Some("real"), &[]),
        case("tangle", Some("ring"), &[KERNEL_CYCLE, TASKS_AND_TIMERS]),
    ]);
}

#[test]
fn tangle_of_seven_in_one_module_passes() {
    let root = workspace("tangle", Some("ring"));
    let ring = ["A", "B", "C", "D", "E", "F", "G"]
        .iter()
        .zip(["B", "C", "D", "E", "F", "G", "A"])
        .map(|(name, next)| {
            format!("pub struct {name} {{\n    pub next: Option<Box<{next}>>,\n}}\n\n")
        })
        .collect::<Vec<_>>()
        .concat();
    fs::write(root.join("src/ring.rs"), ring).unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from([KERNEL_CYCLE.to_owned(), TASKS_AND_TIMERS.to_owned()])
    );
}

#[test]
fn tangle_ignores_same_module_private_free_helpers() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        "pub mod big;\npub mod cap;\npub fn entry() -> usize {\n    cap::CapHandle::new(1).send() + big::T1 { n: 1 }.step_a(&mut big::T2 { n: 2 })\n}\n",
    )
    .unwrap();
    // Positive (exempt): 4 mutually referencing types + 5 private free helper functions in one
    // module (9 Graph members total, but only 4 non-helper members <= HELD_IN_MIND).
    fs::write(
        src.join("cap.rs"),
        "pub struct CapHandle { id: usize }
pub struct Promised { id: usize }
pub struct PromiseAnchor { id: usize }
pub struct DynCancelGuard { id: usize }
impl CapHandle {
    pub fn new(id: usize) -> Self { Self { id } }
    pub fn send(&mut self) -> usize {
        dispatch_encoded(self) + start_request(self) + finish_remote_send(self)
            + make_local_promised(self) + decode_local_outcome(self)
    }
    fn cancel(&mut self) -> usize { Promised { id: self.id }.resolve() }
    fn bump(&mut self) -> usize { self.id += 1; self.id }
}
impl Promised { fn resolve(&mut self) -> usize { PromiseAnchor { id: self.id }.attach() } }
impl PromiseAnchor { fn attach(&mut self) -> usize { DynCancelGuard { id: self.id }.arm() } }
impl DynCancelGuard { fn arm(&mut self) -> usize { CapHandle::new(self.id).cancel() } }
fn dispatch_encoded(h: &mut CapHandle) -> usize { h.bump() }
fn start_request(h: &mut CapHandle) -> usize { Promised { id: h.bump() }.resolve() }
fn finish_remote_send(h: &mut CapHandle) -> usize { PromiseAnchor { id: h.bump() }.attach() }
fn make_local_promised(h: &mut CapHandle) -> usize { Promised { id: h.bump() }.resolve() }
fn decode_local_outcome(h: &mut CapHandle) -> usize { DynCancelGuard { id: h.bump() }.arm() }
",
    )
    .unwrap();
    // Negative (still caught): 8 mutually referencing types in one module (cost-2 ring), plus a
    // private free helper in a cost-1 2-cycle with T1.
    let mut big = String::new();
    let types = ["T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8"];
    for name in types {
        let _ = writeln!(big, "pub struct {name} {{ pub n: usize }}");
    }
    for (idx, &name) in types.iter().enumerate() {
        let next = types[(idx + 1) % types.len()];
        let extra = if idx == 0 { " + helper(self)" } else { "" };
        let _ = writeln!(
            big,
            "impl {name} {{\n    pub fn step_a(&mut self, next: &mut {next}) -> usize {{ next.touch_a() + next.touch_b(){extra} }}\n    pub fn touch_a(&mut self) -> usize {{ self.n += 1; self.n }}\n    pub fn touch_b(&mut self) -> usize {{ self.n += 2; self.n }}\n}}"
        );
    }
    big.push_str("fn helper(t: &mut T1) -> usize { t.touch_a() }\n");
    fs::write(src.join("big.rs"), big).unwrap();

    let found = run(&Configuration {
        root,
        only: vec![korsai::Lint::Tangle],
        ..Configuration::default()
    })
    .unwrap();

    assert!(
        !found.iter().any(|d| d.key.contains("clean::cap::")),
        "unexpected cap tangle: {found:?}"
    );
    assert_eq!(found.len(), 1, "expected only big tangle: {found:?}");
    let big_diag = &found[0];
    assert!(
        !big_diag.fix.contains("helper"),
        "big fix should prefer type-to-type edge over private helper: {}",
        big_diag.fix
    );
    assert!(
        big_diag
            .evidence
            .iter()
            .any(|line| line.starts_with("circle: ") && !line.contains("helper")),
        "big circle should report type ring, not private helper 2-cycle: {:?}",
        big_diag.evidence
    );
}

#[test]
fn tangle_prefers_cross_module_edge_over_private_helper() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        "pub mod alpha;\npub mod beta;\npub fn entry() -> usize {\n    alpha::Alpha { n: 1 }.talk(&mut beta::Beta { n: 2 })\n}\n",
    )
    .unwrap();
    fs::write(
        src.join("alpha.rs"),
        "use crate::beta::Beta;
pub struct Alpha { pub n: usize }
impl Alpha {
    pub fn talk(&mut self, beta: &mut Beta) -> usize {
        alpha_helper(self) + beta.ping(self) + beta.pong(self)
    }
    pub fn a1(&mut self) -> usize { self.n += 1; self.n }
    pub fn a2(&mut self) -> usize { self.n += 2; self.n }
}
fn alpha_helper(a: &mut Alpha) -> usize { a.a1() }
",
    )
    .unwrap();
    fs::write(
        src.join("beta.rs"),
        "use crate::alpha::Alpha;
pub struct Beta { pub n: usize }
impl Beta {
    pub fn ping(&mut self, alpha: &mut Alpha) -> usize { self.n += 1; alpha.a1() + alpha.a2() }
    pub fn pong(&mut self, alpha: &mut Alpha) -> usize { self.n += 2; alpha.a1() }
}
",
    )
    .unwrap();

    let found = run(&Configuration {
        root,
        only: vec![korsai::Lint::Tangle],
        ..Configuration::default()
    })
    .unwrap();

    assert_eq!(found.len(), 1, "expected alpha/beta tangle: {found:?}");
    let cross_diag = &found[0];
    assert!(
        !cross_diag.fix.contains("alpha_helper"),
        "cross-module fix should prefer cross-module edge over private helper: {}",
        cross_diag.fix
    );
    assert!(
        cross_diag.evidence.iter().any(|line| {
            line == "circle: clean::alpha::Alpha -> clean::beta::Beta, clean::beta::Beta -> clean::alpha::Alpha"
        }),
        "cross-module circle should report Alpha <-> Beta, not Alpha <-> alpha_helper: {:?}",
        cross_diag.evidence
    );
}

fn only_found(fixture: &str, variant: Option<&str>, rule: korsai::Lint) -> Vec<korsai::Diagnostic> {
    run(&Configuration {
        root: workspace(fixture, variant),
        only: vec![rule],
        ..Configuration::default()
    })
    .unwrap()
}

fn only(fixture: &str, variant: Option<&str>, rule: korsai::Lint) -> BTreeSet<String> {
    keyed(&only_found(fixture, variant, rule))
}

#[test]
fn pass_through_layer() {
    let rule = korsai::Lint::PassThroughLayer;
    // Sync service over a repository, async service over a trait store, a module of free
    // functions over the service, services that forward through a lock, beside constructors or
    // with a request's field; silent for a `Deref` adapter, a newtype exposing a subset, a
    // layer that does work, a tiny one, private forwarders and trait impls.
    let found = only_found("pass_layer", None, rule);
    assert_eq!(
        keyed(&found),
        BTreeSet::from([
            "pass-through-layer shop::api".to_owned(),
            "pass-through-layer shop::locked::BuiltService".to_owned(),
            "pass-through-layer shop::locked::LockedService".to_owned(),
            "pass-through-layer shop::locked::RequestService".to_owned(),
            "pass-through-layer shop::orders::OrderService".to_owned(),
            "pass-through-layer shop::service::UserService".to_owned(),
        ])
    );
    // Constructors stay out of the count.
    assert_eq!(
        report(&found, "shop::locked::BuiltService").evidence[0],
        "3 of its 4 public functions only forward to `shop::repo::UserRepository`, passing their arguments unchanged"
    );
    check(&[
        case(
            "shallow",
            None,
            &[
                "panic-reachable-from-pub inventory::store::table::Table::put",
                "panic-reachable-from-pub inventory::store::table::Table::take",
                "panic-reachable-from-pub inventory::store::table::Table::value",
            ],
        ),
        case("generic_bound", None, &[]),
    ]);
    // A publishable library's public type over an internal one is a facade, not a layer.
    assert_eq!(only("pass_facade", None, rule), BTreeSet::new());
    assert_eq!(
        only("pass_facade", Some("unpublished"), rule),
        BTreeSet::from(["pass-through-layer dates::Parser".to_owned()])
    );
}

#[test]
fn inert_config_field() {
    let rule = korsai::Lint::InertConfigField;
    let inert = [
        "inert-config-field svc::cli::Cli::dry_run",
        "inert-config-field svc::cli::Command::Serve::workers",
        "inert-config-field svc::config::Config::retry_backoff_ms",
        "inert-config-field svc::config::Config::timeout_secs",
        "inert-config-field svc::config::Config::verbose_logging",
        "inert-config-field svc::config::DatabaseConfig::pool_size",
        "inert-config-field svc::config::Extra::region",
        "inert-config-field svc::protocol::Limits::max_bytes",
    ];
    let found = only_found("inert_config", None, rule);
    assert_eq!(keyed(&found), inert.map(str::to_owned).into());
    // Printing the loaded config back is a round trip: it makes no field take effect.
    assert_eq!(
        only("inert_config", Some("serialized"), rule),
        inert.map(str::to_owned).into()
    );
    // A publishable library's public config may be read by its users.
    assert_eq!(only("inert_library", None, rule), BTreeSet::new());
    assert_eq!(
        only("inert_library", Some("unpublished"), rule),
        BTreeSet::from(["inert-config-field settings::Settings::max_connections".to_owned()])
    );
    let notes: Vec<String> = found
        .into_iter()
        .filter(|diagnostic| diagnostic.key.ends_with("verbose_logging"))
        .flat_map(|diagnostic| diagnostic.evidence)
        .collect();
    assert!(
        notes
            .iter()
            .any(|note| note.starts_with("read only by tests, at src/config.rs:")),
        "{notes:?}"
    );
}

#[test]
fn shallow_module_is_removed() {
    let args = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let error = korsai::parse(args("--only shallow-module"))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("`shallow-module` was removed") && error.contains("pass-through-layer"),
        "{error}"
    );
}

#[test]
fn time_in_test() {
    check(&[case(
        "clock",
        None,
        &[
            "time-in-test clock::reads_a_renamed_clock",
            "time-in-test clock::ticks",
            "time-in-test clock::waits",
        ],
    )]);
}

fn layout(modules: usize, lines: usize) -> BTreeSet<String> {
    layout_keys(layout_workspace(modules, lines))
}

fn layout_keys(root: PathBuf) -> BTreeSet<String> {
    keys(root)
        .into_iter()
        .filter(|key| key.starts_with("wide-directory") || key.starts_with("long-file"))
        .collect()
}

/// Turns on the layout rules, which are off by default.
const LAYOUT_RULES: &str =
    "[rules.long-file]\nenabled = true\n\n[rules.wide-directory]\nenabled = true\n";

/// The `clean` fixture rewritten to `modules` sibling files, the first `lines` long.
fn layout_workspace(modules: usize, lines: usize) -> PathBuf {
    let root = workspace("clean", None);
    let src = root.join("src");
    for entry in fs::read_dir(&src).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            fs::remove_dir_all(entry.path()).unwrap();
        } else {
            fs::remove_file(entry.path()).unwrap();
        }
    }
    let declarations = (0..modules)
        .map(|at| format!("pub mod m{at:02};\n"))
        .collect::<Vec<_>>()
        .concat();
    fs::write(src.join("lib.rs"), declarations).unwrap();
    for at in 0..modules {
        fs::write(src.join(format!("m{at:02}.rs")), "pub fn f() {}\n").unwrap();
    }
    let long_file = format!(
        "pub fn f() {{}}\n{}",
        "// pad\n".repeat(lines.saturating_sub(1))
    );
    fs::write(src.join("m00.rs"), long_file).unwrap();
    fs::write(root.join("korsai.toml"), LAYOUT_RULES).unwrap();
    root
}

#[test]
fn wide_directory_and_long_file_limits() {
    assert_eq!(layout(15, 2_000), BTreeSet::new());
    assert_eq!(
        layout(16, 2_001),
        BTreeSet::from([
            "long-file src/m00.rs".to_owned(),
            "wide-directory src/".to_owned()
        ])
    );
}

#[test]
fn layout_limits_are_configurable() {
    let root = layout_workspace(4, 0);
    // 6 lines of code, 2 blank ones and 4 of comments; docs and the test module do not count.
    fs::write(
        root.join("src/m00.rs"),
        r#"//! Docs.

// A comment.
/* A block
   of three
   lines. */

pub fn f() -> &'static str { // trailing
    "
// not a comment
"
}
#[cfg(test)]
mod tests {
    // A comment in tests.

    #[test]
    fn runs() {
        assert!(!super::f().is_empty());
    }
}
"#,
    )
    .unwrap();
    let with = |options: &str| {
        fs::write(root.join("korsai.toml"), options).unwrap();
        layout_keys(root.clone())
    };
    let long = BTreeSet::from(["long-file src/m00.rs".to_owned()]);
    let wide = BTreeSet::from(["wide-directory src/".to_owned()]);
    let none = BTreeSet::new();
    assert_eq!(with(""), none);
    for (skips, counted) in [
        ("", 12),
        ("skip_blank_lines = true\n", 10),
        ("skip_comments = true\n", 8),
        ("skip_blank_lines = true\nskip_comments = true\n", 6),
    ] {
        let limit = |most: usize| format!("[rules.long-file]\nmax_lines = {most}\n{skips}");
        assert_eq!(with(&limit(counted)), none, "{skips}");
        assert_eq!(with(&limit(counted - 1)), long, "{skips}");
    }
    assert_eq!(with("[rules.wide-directory]\nmax_entries = 4\n"), none);
    assert_eq!(with("[rules.wide-directory]\nmax_entries = 3\n"), wide);
}

#[test]
fn wide_file_counts_what_a_file_offers() {
    let root = layout_workspace(2, 0);
    // Six items for others: `Cart`, `Priced`, `total`, `LIMIT`, `COUNT` and `Id`.
    fs::write(
        root.join("src/m00.rs"),
        "pub struct Cart {
    pub items: u32,
}

impl Cart {
    pub fn items(&self) -> u32 {
        self.items
    }
}

pub(crate) trait Priced {
    fn price(&self) -> u32;
}

impl Priced for Cart {
    fn price(&self) -> u32 {
        private(self.items)
    }
}

pub(super) fn total(cart: &impl Priced) -> u32 {
    cart.price()
}

pub const LIMIT: u32 = 3;
pub static COUNT: u32 = 4;
pub type Id = u32;
pub use std::mem::swap;

pub mod inner {
    pub fn grouped() {}
}

macro_rules! made {
    ($name:ident) => {
        pub fn $name() {}
    };
}
made!(from_a_macro);

struct Hidden;

fn private(value: u32) -> u32 {
    let _ = Hidden;
    value
}

#[cfg(test)]
pub fn for_tests() {}
",
    )
    .unwrap();
    let wide = |most: usize| -> Vec<korsai::Diagnostic> {
        fs::write(
            root.join("korsai.toml"),
            format!("only = [\"wide-file\"]\n[rules.wide-file]\nmax_items = {most}\n"),
        )
        .unwrap();
        diagnostics(root.clone())
    };
    // In the crate root too, `pub(crate)` offers an item and nothing does not.
    let lib = root.join("src/lib.rs");
    let declared = fs::read_to_string(&lib).unwrap();
    fs::write(
        &lib,
        format!("{declared}pub(crate) fn offered() {{}}\nfn kept() {{}}\n"),
    )
    .unwrap();
    assert_eq!(
        wide(0).first().map(|found| found.evidence.clone()),
        Some(vec!["1 function: offered".to_owned()])
    );
    assert_eq!(wide(6).len(), 0);
    let found = wide(5);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].key, "src/m00.rs");
    assert_eq!(
        found[0].evidence,
        [
            "3 types and traits: Cart, Priced, Id",
            "1 function: total",
            "2 constants and statics: LIMIT, COUNT",
        ]
    );
}

#[test]
fn wide_directory_counts_only_hand_written_members() {
    let root = layout_workspace(10, 0);
    let src = root.join("src");
    let mut lib = fs::read_to_string(src.join("lib.rs")).unwrap();
    for at in 0..10 {
        fs::write(
            src.join(format!("g{at:02}.rs")),
            "// This file is automatically generated from a descriptor\npub fn f() {}\n",
        )
        .unwrap();
        writeln!(lib, "pub mod g{at:02};").unwrap();
    }
    fs::write(src.join("lib.rs"), lib).unwrap();
    assert_eq!(layout_keys(root), BTreeSet::new());
}

#[test]
fn derived_impls_do_not_trigger_field_leak() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(src.join("lib.rs"), "pub mod data;\npub mod user;\n").unwrap();
    fs::write(
        src.join("data.rs"),
        "#[derive(Debug, Clone)]\npub struct Config {\n    pub items: Vec<u32>,\n    secret: u64,\n}\n\npub fn make() -> Config {\n    Config { items: Vec::new(), secret: 1 }\n}\n",
    )
    .unwrap();
    fs::write(
        src.join("user.rs"),
        "use crate::data::Config;\n\npub fn push(cfg: &mut Config, value: u32) {\n    cfg.items.push(value);\n}\n",
    )
    .unwrap();
    assert_eq!(keys(root), BTreeSet::new());
}

#[test]
fn time_in_unit_test_helper() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        "use std::time::{Duration, Instant};\n\npub fn prod_now() -> Instant {\n    Instant::now()\n}\n\n#[cfg(test)]\nmod tests {\n    use super::{Duration, Instant};\n\n    fn helper() {\n        assert!(Instant::now().elapsed() < Duration::from_secs(5));\n    }\n\n    #[test]\n    fn checks() {\n        helper();\n    }\n\n    #[test]\n    fn deterministic_anchor_is_allowed() {\n        let base = Instant::now();\n        let _ = base + Duration::from_secs(1);\n    }\n}\n",
    )
    .unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from(["time-in-test clean::tests::helper".to_owned()])
    );
}

#[test]
fn incremental_rerun_updates_diagnostics() {
    let root = workspace("module_cycle", None);
    assert_eq!(
        keys(root.clone()),
        BTreeSet::from(["module-cycle net::kinds,net::socket".to_owned()])
    );
    let moved = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/variants/module_cycle/moved/src");
    for file in ["kinds.rs", "socket.rs"] {
        let content = fs::read(moved.join(file)).unwrap();
        fs::write(root.join("src").join(file), content).unwrap();
    }
    assert_eq!(keys(root), BTreeSet::new());
}

#[test]
fn consuming_builder_and_scalar_enums_do_not_false_positive() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(src.join("lib.rs"), "pub mod client;\npub mod user;\n").unwrap();
    fs::write(
        src.join("client.rs"),
        "#[derive(Clone, Copy)]\npub enum Level { Ok, Fail }\nimpl Level { pub fn is_fail(self) -> bool { matches!(self, Level::Fail) } }\n\npub struct Client {\n    pub level: Level,\n    pub fresh: Option<bool>,\n    pub items: Option<Vec<u32>>,\n    cache: Option<Vec<String>>,\n    marker: (),\n    secret: u64,\n}\n\nimpl Client {\n    pub fn new() -> Self {\n        Self { level: Level::Ok, fresh: Some(true), items: Some(Vec::new()), cache: None, marker: (), secret: 1 }\n    }\n    pub fn with_cache(mut self, cache: Vec<String>) -> Self {\n        self.cache = Some(cache);\n        self\n    }\n    pub fn cache(&self) -> Option<&Vec<String>> {\n        self.cache.as_ref()\n    }\n    pub fn ready(&self) -> bool {\n        self.secret > 0\n    }\n}\n",
    )
    .unwrap();
    fs::write(
        src.join("user.rs"),
        "use crate::client::Client;\n\npub fn use_client() -> (bool, bool, Option<Vec<u32>>) {\n    let mut c = Client::new().with_cache(vec![String::from(\"a\")]);\n    let fail = c.level.is_fail();\n    let fresh = c.fresh.map(|b| !b).unwrap_or(false);\n    let taken = c.items.take();\n    (fail, fresh, taken)\n}\n",
    )
    .unwrap();
    // `level.is_fail()`, `fresh.map(...)`, and consuming builder `with_cache(mut self)`
    // must NOT false-positive, while `c.items.take()` (&mut self) MUST still be caught!
    assert_eq!(
        keys(root),
        BTreeSet::from(["field-leak clean::client::Client::items".to_owned()])
    );
}

#[test]
fn long_file_ignores_inline_cfg_test_and_generated_files() {
    let root = workspace("clean", None);
    fs::write(root.join("korsai.toml"), LAYOUT_RULES).unwrap();
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        "pub mod prod_with_tests;\npub mod gen_file;\n",
    )
    .unwrap();
    let prod_with_tests = format!(
        "pub fn ok() -> u32 {{ 1 }}\n\n#[cfg(test)]\nmod tests {{\n{}\n    #[test]\n    fn runs() {{ assert_eq!(super::ok(), 1); }}\n}}\n",
        "    // test pad\n".repeat(2_100)
    );
    fs::write(src.join("prod_with_tests.rs"), prod_with_tests).unwrap();
    let gen_file = format!(
        "//! This is a generated file, please do not edit manually.\npub fn generated() -> u32 {{ 2 }}\n{}",
        "// gen pad\n".repeat(2_100)
    );
    fs::write(src.join("gen_file.rs"), gen_file).unwrap();
    let doc_heavy = format!(
        "{}pub fn documented() -> u32 {{ 3 }}\n",
        "/// doc line\n".repeat(2_100)
    );
    fs::write(src.join("doc_heavy.rs"), doc_heavy).unwrap();
    fs::write(
        src.join("lib.rs"),
        "pub mod prod_with_tests;\npub mod gen_file;\npub mod doc_heavy;\n",
    )
    .unwrap();
    assert_eq!(keys(root), BTreeSet::new());
}

#[test]
fn silent_error_catches_swallowed_results_and_ignores_benign_cases() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        r#"use std::fmt::Write as _;

pub struct MyErr;

fn fallible() -> Result<u32, MyErr> {
    Ok(1)
}

pub fn swallows_let() {
    let _ = fallible();
}

pub fn swallows_ok() {
    fallible().ok();
}

pub fn swallows_unwrap_or_default() -> u32 {
    fallible().unwrap_or_default()
}

pub fn swallows_unwrap_or_else() -> u32 {
    fallible().unwrap_or_else(|_| 0)
}

pub fn swallows_match() {
    match fallible() {
        Ok(_) => {}
        Err(_) => {}
    }
}

pub fn benign_cases(n: u64, opt: Option<u32>, xs: &[u32]) -> (u32, u32, usize, String, usize) {
    let clamped = u32::try_from(n).unwrap_or(u32::MAX);
    let from_opt = opt.unwrap_or_default();
    let idx = xs.binary_search(&1).unwrap_or(0);
    let mut s = String::new();
    let _ = s.write_str("ok");
    let threads = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let (tx, _rx) = std::sync::mpsc::channel::<u32>();
    let _ = tx.send(1);
    (clamped, from_opt, idx, s, threads)
}

pub fn saturating_add_example() -> u32 {
    fallible().unwrap_or_else(|_| u32::MAX)
}

pub struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fallible();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_swallow_ignored() {
        let _ = fallible();
    }
}
"#,
    )
    .unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from([
            "silent-error clean::swallows_let".to_owned(),
            "silent-error clean::swallows_match".to_owned(),
            "silent-error clean::swallows_ok".to_owned(),
            "silent-error clean::swallows_unwrap_or_default".to_owned(),
            "silent-error clean::swallows_unwrap_or_else".to_owned(),
        ])
    );
}

#[test]
fn silent_error_leaves_functions_called_only_from_drop_alone() {
    let root = workspace("clean", None);
    fs::write(
        root.join("src/lib.rs"),
        r#"use std::path::PathBuf;

pub struct Guard(PathBuf);

impl Guard {
    fn cleanup(&self) {
        self.remove(2);
    }

    fn remove(&self, tries: u32) {
        let _ = std::fs::remove_file(&self.0);
        if tries > 0 {
            self.remove(tries - 1);
        }
    }

    fn shared(&self) {
        let _ = std::fs::remove_dir(&self.0);
    }

    pub fn close(&self) {
        self.shared();
    }

    pub fn exported(&self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }

    fn never_called_from_drop(&self) {
        let _ = std::fs::metadata(&self.0);
    }

    pub fn probe(&self) {
        self.never_called_from_drop();
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.cleanup();
        self.shared();
        self.exported();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test_may_call_it_too() {
        super::Guard("x".into()).cleanup();
    }
}
"#,
    )
    .unwrap();
    assert_eq!(
        configured_keys(&Configuration {
            root,
            only: vec![korsai::Lint::SilentError],
            ..Configuration::default()
        }),
        BTreeSet::from([
            "silent-error clean::Guard::exported".to_owned(),
            "silent-error clean::Guard::never_called_from_drop".to_owned(),
            "silent-error clean::Guard::shared".to_owned(),
        ])
    );
}

#[test]
fn blocking_in_async_catches_direct_and_transitive_but_allows_offload() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        r#"use std::io;

pub async fn direct_blocking() -> io::Result<String> {
    std::fs::read_to_string("config.toml")
}

fn sync_helper() -> io::Result<Vec<u8>> {
    std::fs::read("data.bin")
}

pub async fn transitive_blocking() -> io::Result<Vec<u8>> {
    sync_helper()
}

pub async fn offloaded_blocking() {
    let handle = std::thread::spawn(|| {
        let _ = sync_helper();
        let _ = std::fs::read("other.bin");
    });
    drop(handle);
}

pub fn pure_sync_ok() -> io::Result<Vec<u8>> {
    std::fs::read("ok.bin")
}
"#,
    )
    .unwrap();
    let found: BTreeSet<String> = keys(root)
        .into_iter()
        .filter(|k| k.starts_with("blocking-in-async "))
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "blocking-in-async clean::direct_blocking".to_owned(),
            "blocking-in-async clean::transitive_blocking".to_owned(),
        ])
    );
}

#[test]
fn stringly_error_catches_pub_string_errors_including_async_and_aliases() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        "pub type StrResult<T> = Result<T, &'static str>;

pub struct DomainErr;

pub fn bad_string() -> Result<u32, String> {
    Ok(1)
}

pub async fn bad_async() -> Result<(), String> {
    Ok(())
}

pub fn bad_alias() -> StrResult<u32> {
    Ok(2)
}

fn private_ok() -> Result<(), String> {
    Ok(())
}

pub fn good_typed() -> Result<(), DomainErr> {
    if private_ok().is_ok() {
        Ok(())
    } else {
        Err(DomainErr)
    }
}
",
    )
    .unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from([
            "stringly-error clean::bad_alias".to_owned(),
            "stringly-error clean::bad_async".to_owned(),
            "stringly-error clean::bad_string".to_owned(),
        ])
    );
}

#[test]
fn single_impl_trait_catches_dead_and_single_impl_private_traits() {
    let root = workspace("clean", None);
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"clean\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n",
    )
    .unwrap();
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        r#"trait DeadTrait {
    fn go(&self);
}

trait SingleTrait {
    fn run(&self) -> u32;
}

struct Concrete;
impl SingleTrait for Concrete {
    fn run(&self) -> u32 {
        1
    }
}

trait MockedTrait {
    fn fetch(&self) -> u32;
}

struct RealStore;
impl MockedTrait for RealStore {
    fn fetch(&self) -> u32 {
        42
    }
}

trait StrExt {
    fn is_hi(&self) -> bool;
}
impl StrExt for str {
    fn is_hi(&self) -> bool {
        self == "hi"
    }
}

trait Blanket {
    fn tag(&self) -> u8;
}
impl<T> Blanket for T {
    fn tag(&self) -> u8 {
        0
    }
}

trait Marker {}
impl Marker for Concrete {}

pub fn entry() -> u32 {
    let c = Concrete;
    let s = RealStore;
    let _ = "hi".is_hi();
    c.run() + s.fetch() + u32::from(c.tag())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct FakeStore;
    impl MockedTrait for FakeStore {
        fn fetch(&self) -> u32 {
            0
        }
    }
    #[test]
    fn uses_mock() {
        assert_eq!(FakeStore.fetch(), 0);
    }
}
"#,
    )
    .unwrap();
    let found: BTreeSet<String> = keys(root.clone())
        .into_iter()
        .filter(|k| k.starts_with("single-impl-trait "))
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "single-impl-trait clean::DeadTrait".to_owned(),
            "single-impl-trait clean::SingleTrait".to_owned(),
        ])
    );

    fs::write(
        root.join("korsai.toml"),
        "[rules.single-impl-trait]\ncount_test_impls = false\n",
    )
    .unwrap();
    let mocked: Vec<String> = diagnostics(root)
        .into_iter()
        .filter(|d| d.lint.name() == "single-impl-trait")
        .map(|d| format!("{} {}", d.key, d.message))
        .collect();
    assert_eq!(mocked.len(), 3, "{mocked:?}");
    assert!(
        mocked
            .iter()
            .any(|m| m.starts_with("clean::MockedTrait ")
                && m.contains("its test doubles do not count")),
        "{mocked:?}"
    );
}

#[test]
fn unwired_code_catches_test_only_and_allow_dead_code_items() {
    let root = workspace("clean", None);
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"clean\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n",
    )
    .unwrap();
    let src = root.join("src");
    fs::remove_file(src.join("lib.rs")).unwrap();
    fs::write(
        src.join("main.rs"),
        r#"pub fn wired() -> u32 {
    1
}

pub fn only_tested() -> u32 {
    2
}

#[allow(dead_code)]
fn suppressed_slop() -> u32 {
    3
}

#[allow(dead_code, reason = "used under feature flag")]
fn justified_gated() -> u32 {
    4
}

fn used_in_thread_local() -> u32 {
    5
}

thread_local! {
    static VAL: u32 = used_in_thread_local();
}

fn _assert_send() {}

fn main() {
    let _ = wired();
    VAL.with(|v| {
        let _ = *v;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_only_tested() {
        assert_eq!(only_tested(), 2);
    }
}
"#,
    )
    .unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from([
            "unwired-code clean::only_tested".to_owned(),
            "unwired-code clean::suppressed_slop".to_owned(),
        ])
    );
}

#[test]
fn legacy_cycles_tangles_and_field_leak_refinements() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        "pub mod error;
pub mod fmt;
pub mod peer;
pub mod parser;
pub mod source;
pub mod registry;

pub fn entry() -> usize {
    let mut e = error::ErrBox::new(1);
    let _ = e.render();
    let _ = peer::inspect_peer();
    let _ = parser::f0(1);
    let mut reg = registry::Registry::new();
    let mut s = registry::Dummy;
    reg.register(&mut s);
    1
}
",
    )
    .unwrap();
    fs::write(
        src.join("error.rs"),
        "pub struct ErrBox {
    code: u32,
}

impl ErrBox {
    pub fn new(code: u32) -> Self { Self { code } }
    pub(crate) fn code(&self) -> u32 { self.code }
    pub fn render(&mut self) -> String { self.format_inner() }
}
",
    )
    .unwrap();
    fs::write(
        src.join("fmt.rs"),
        r#"use crate::error::ErrBox;
impl ErrBox {
    pub(crate) fn format_inner(&self) -> String { format!("err-{}", self.code()) }
}
"#,
    )
    .unwrap();
    fs::write(
        src.join("peer.rs"),
        "pub struct Finder { needle: Vec<u8>, pos: usize }
impl Finder {
    pub fn new(needle: Vec<u8>) -> Self { Self { needle, pos: 0 } }
    pub fn step(&mut self) -> usize { self.pos += 1; self.pos }
}
pub fn inspect_peer() -> usize {
    let mut f = Finder::new(vec![1, 2, 3]);
    f.step() + f.needle.len()
}
",
    )
    .unwrap();
    fs::write(
        src.join("parser.rs"),
        "pub fn f0(n: u32) -> u32 { if n == 0 { 0 } else { f1(n - 1) } }
pub fn f1(n: u32) -> u32 { if n == 0 { 1 } else { f2(n - 1) } }
pub fn f2(n: u32) -> u32 { if n == 0 { 2 } else { f3(n - 1) } }
pub fn f3(n: u32) -> u32 { if n == 0 { 3 } else { f4(n - 1) } }
pub fn f4(n: u32) -> u32 { if n == 0 { 4 } else { f5(n - 1) } }
pub fn f5(n: u32) -> u32 { if n == 0 { 5 } else { f6(n - 1) } }
pub fn f6(n: u32) -> u32 { if n == 0 { 6 } else { f7(n - 1) } }
pub fn f7(n: u32) -> u32 { if n == 0 { 7 } else { f0(n - 1) } }
",
    )
    .unwrap();
    fs::write(
        src.join("source.rs"),
        "use crate::registry::Registry;\npub trait Source { fn register(&mut self, registry: &mut Registry); }\n",
    )
    .unwrap();
    fs::write(
        src.join("registry.rs"),
        "use crate::source::Source;
pub struct Registry { count: usize }
impl Registry {
    pub fn new() -> Self { Self { count: 0 } }
    pub fn register<S: Source>(&mut self, src: &mut S) { self.count += 1; src.register(self); }
}
pub struct Dummy;
impl Source for Dummy { fn register(&mut self, _registry: &mut Registry) {} }
",
    )
    .unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from(["impl-away-from-type clean::fmt::impl ErrBox".to_owned()])
    );
}

#[test]
fn generated_header_block_doc_and_unix_epoch_nonce_refinements() {
    let root = workspace("clean", None);
    let src = root.join("src");
    fs::write(
        src.join("lib.rs"),
        "pub mod generated;
pub mod doc_heavy;

pub fn entry() -> usize {
    let _ = generated::VALUE;
    doc_heavy::work()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[test]
    fn unique_temp_dir_nonce_is_allowed() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        assert!(nanos > 0);
    }

    #[test]
    fn sleep_with_system_time_still_reports() {
        let _ = SystemTime::now().duration_since(UNIX_EPOCH);
        std::thread::sleep(Duration::from_millis(1));
    }
}
",
    )
    .unwrap();
    fs::write(
        src.join("generated.rs"),
        format!(
            "// Generated by test-codegen.\npub const VALUE: u32 = 1;\n{}",
            "// line\n".repeat(2_050)
        ),
    )
    .unwrap();
    fs::write(
        src.join("doc_heavy.rs"),
        format!(
            "/*!\n{}*/\npub fn work() -> usize {{ 1 }}\n",
            "doc line\n".repeat(2_050)
        ),
    )
    .unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from([
            "time-in-test clean::tests::sleep_with_system_time_still_reports".to_owned()
        ])
    );
}

fn reports(root: PathBuf, lint: &str) -> Vec<korsai::Diagnostic> {
    diagnostics(root)
        .into_iter()
        .filter(|diagnostic| diagnostic.lint.name() == lint)
        .collect()
}

/// The findings of `panic-reachable-from-pub` alone, which then reports the `unwrap`s of
/// lookups too.
fn panic_reports(root: PathBuf) -> Vec<korsai::Diagnostic> {
    run(&Configuration {
        root,
        only: vec![korsai::Lint::PanicReachableFromPub],
        ..Configuration::default()
    })
    .unwrap()
}

fn report<'a>(found: &'a [korsai::Diagnostic], key: &str) -> &'a korsai::Diagnostic {
    found
        .iter()
        .find(|diagnostic| diagnostic.key == key)
        .unwrap_or_else(|| panic!("no diagnostic for {key}"))
}

#[test]
fn unwired_code_follows_reachability_and_reports_dead_groups() {
    check(&[case(
        "prec_unwired",
        None,
        &[
            "unwired-code prec_unwired::Engine",
            "unwired-code prec_unwired::Meter::reset",
            "unwired-code prec_unwired::ping",
            "unwired-code prec_unwired::tested_entry",
        ],
    )]);
    let found = reports(workspace("prec_unwired", None), "unwired-code");
    let engine = report(&found, "prec_unwired::Engine");
    assert_eq!(
        engine.message,
        "4 items around `prec_unwired::Engine` are unreachable from production code"
    );
    assert_eq!(engine.evidence.len(), 4);
    let ping = report(&found, "prec_unwired::ping");
    assert!(
        ping.evidence
            .iter()
            .any(|note| note.ends_with("`prec_unwired::pong`"))
    );
    let tested = report(&found, "prec_unwired::tested_entry");
    assert_eq!(
        tested.message,
        "2 items around `prec_unwired::tested_entry` are only referenced from tests (1 test reference)"
    );
    assert!(found.iter().all(|diagnostic| diagnostic.location.is_some()));
}

#[test]
fn unwired_code_counts_range_patterns_and_foreign_signatures() {
    check(&[case(
        "unwired_patterns_ffi",
        None,
        &["unwired-code unwired_patterns_ffi::UNUSED_LIMIT"],
    )]);
}

#[test]
fn blocking_in_async_tables_offloads_and_future_returning_roots() {
    let found = reports(workspace("prec_async", None), "blocking-in-async");
    let keys: BTreeSet<&str> = found
        .iter()
        .map(|diagnostic| diagnostic.key.as_str())
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "prec_async::async_closure_in_sync",
            "prec_async::boxed_direct",
            "prec_async::boxed_transitive",
            "prec_async::file_io",
            "prec_async::future_transitive",
            "prec_async::main",
            "prec_async::path_checks",
            "prec_async::resolves",
            "prec_async::syncs",
            "prec_async::waits",
        ])
    );
    assert!(
        report(&found, "prec_async::boxed_direct")
            .message
            .starts_with("`prec_async::boxed_direct` runs on the async executor and calls")
    );
    assert!(
        report(&found, "prec_async::file_io")
            .message
            .contains("`<std::fs::File as std::io::Read>::read_to_string`")
    );
    assert!(
        report(&found, "prec_async::waits")
            .message
            .contains("`std::sync::mpsc::Receiver::recv`, `std::thread::JoinHandle::join`")
    );
    assert!(
        report(&found, "prec_async::main")
            .evidence
            .iter()
            .any(|note| note.starts_with("startup code in `main`"))
    );
}

#[test]
fn silent_error_new_kinds_and_deliberate_choices() {
    let found = reports(workspace("prec_errors", None), "silent-error");
    let kinds: BTreeSet<(String, String)> = found
        .iter()
        .map(|diagnostic| (diagnostic.key.clone(), diagnostic.message.clone()))
        .collect();
    let expected = [
        (
            "borrowed_field_discarded",
            "`let _ = p.read`, `p.read.as_ref().map(|v| *v).unwrap_or_default()`",
        ),
        (
            "borrowed_field_other_handled",
            "`p.read.as_ref().map(|v| *v).unwrap_or_default()`",
        ),
        (
            "borrowed_result_dropped",
            "`r.as_ref().map(|v| *v).unwrap_or_default()`",
        ),
        (
            "borrowed_result_only_is_ok",
            "`r.as_ref().map(|v| *v).unwrap_or_default()`",
        ),
        ("closure_bound_to_local", "`fallible().unwrap_or_default()`"),
        (
            "default_on_failure",
            "`Err(_) => return Default::default()`",
        ),
        ("dropped", "`drop(fallible())`"),
        ("empty_err_arm", "`Err(_) => {}`"),
        ("format_fallback", "`fallible().unwrap_or_default()`"),
        (
            "if_let_without_else",
            "`if let Ok(text) = std::fs::read_to_string(\"config.toml\")`",
        ),
        // A suppression without a reason is ignored; with one, the finding is suppressed.
        ("korsai_allow_without_reason", "`let _ = fallible()`"),
        ("korsai_ignore_without_reason", "`let _ = fallible()`"),
        ("lookalike_flush", "`let _ = tx.flush()`"),
        ("lookalike_send_error", "`let _ = local_send()`"),
        ("lookalike_sender", "`let _ = tx.send(1)`"),
        ("narrating_comment_above", "`let _ = fallible()`"),
        ("narrating_comment_after", "`let _ = fallible()`"),
        ("narrating_comment_in_arm", "`Err(_) => { }`"),
        ("println_fallback", "`fallible().unwrap_or_default()`"),
        ("poison_if_let_lock", "`if let Ok(guard) = m.lock()`"),
        ("poison_if_let_read", "`if let Ok(guard) = m.read()`"),
        ("poison_if_let_write", "`if let Ok(mut guard) = m.write()`"),
        ("poison_let_wild", "`let _ = m.lock()`"),
        ("poison_ok_dropped", "`m.lock().ok()`"),
        (
            "poison_ok_into_if_let_some",
            "`if let Some(guard) = m.lock().ok()`",
        ),
        (
            "sort_by_key_fresh_fallible",
            "`fallible().unwrap_or_default()`",
        ),
        (
            "sort_by_key_outer_borrowed_unhandled",
            "`r.as_ref().copied().unwrap_or_default()`",
        ),
        ("success_on_failure", "`Err(_) => return Ok(0)`"),
        ("unused_underscore_binding", "`let _pending = fallible()`"),
    ]
    .map(|(name, kind)| {
        let key = format!("prec_errors::{name}");
        let message = format!("`{key}` silently discards errors: {kind}");
        (key, message)
    });
    assert_eq!(kinds, BTreeSet::from(expected));
}

#[test]
fn time_in_test_reports_sleeps_and_asserted_measurements_only() {
    check(&[case(
        "prec_clock",
        None,
        &[
            "time-in-test prec_clock::asserts_on_a_measurement",
            "time-in-test prec_clock::asserts_on_a_stored_measurement",
            "time-in-test prec_clock::paused_but_the_thread_sleeps",
            "time-in-test prec_clock::sleeps",
        ],
    )]);
}

#[test]
fn wide_directory_skips_workspace_package_and_bin_directories() {
    let root = workspace("clean", None);
    let members = (0..16)
        .map(|at| format!("\"crates/c{at:02}\""))
        .collect::<Vec<_>>()
        .join(", ");
    fs::remove_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!("[workspace]\nmembers = [{members}, \"tool\"]\nresolver = \"2\"\n"),
    )
    .unwrap();
    for at in 0..16 {
        let package = root.join(format!("crates/c{at:02}"));
        fs::create_dir_all(package.join("src")).unwrap();
        fs::write(
            package.join("Cargo.toml"),
            format!("[package]\nname = \"c{at:02}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        )
        .unwrap();
        fs::write(package.join("src/lib.rs"), "pub fn f() -> u32 { 1 }\n").unwrap();
    }
    let bins = root.join("tool/src/bin");
    fs::create_dir_all(&bins).unwrap();
    fs::write(
        root.join("tool/Cargo.toml"),
        "[package]\nname = \"tool\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
    )
    .unwrap();
    for at in 0..16 {
        fs::write(bins.join(format!("b{at:02}.rs")), "fn main() {}\n").unwrap();
    }
    fs::write(root.join("korsai.toml"), LAYOUT_RULES).unwrap();
    let wide: BTreeSet<String> = keys(root)
        .into_iter()
        .filter(|key| key.starts_with("wide-directory"))
        .collect();
    assert_eq!(wide, BTreeSet::new());
}

#[test]
fn ident_non_lib_targets_keep_their_own_modules() {
    // `src/bin/tool/{net,util}.rs` must not merge with the library's `src/{net,util}.rs`: no
    // module cycle across them, and each `lib_dead` is its own item. The library compiled with
    // `--test` still unifies with the normal library (`only_tested` is only test-referenced).
    // `src/main.rs` and the library both compile `src/shared.rs`: one item, plain name.
    // References written by `common::log_event!` keep `common::telemetry::emit` alive.
    check(&[case(
        "ident_targets",
        None,
        &[
            "unwired-code app::bin:tool::util::lib_dead",
            "unwired-code app::only_tested",
            "unwired-code app::shared::shared_dead",
            "pub-without-workspace-user app::util::helper",
            "unwired-code app::util::lib_dead",
            "unwired-code common::telemetry::never_emitted",
        ],
    )]);
}

#[test]
fn ident_impls_keep_generic_arguments_apart() {
    // `Handler<u8>` and `Handler<u16>` on one type are two implementations; `Codec<u8>` alone is
    // one; `Wrap<u8>::widen` being used does not keep `Wrap<u16>::widen` alive.
    check(&[case(
        "ident_impls",
        None,
        &[
            "single-impl-trait impls::Codec",
            "unwired-code impls::Wrap<u16>::widen",
        ],
    )]);
}

/// One type implements two traits of one name (`alpha::Config`, `beta::Config`) in one module,
/// in production and in a test: each trait has its own implementation and its own double.
#[test]
fn single_impl_trait_tells_traits_of_one_name_apart() {
    let found = reports(
        workspace("single_impl_same_name", None),
        "single-impl-trait",
    );
    let keys: Vec<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(keys, ["app::gamma::Lonely"]);
}

/// A trait that a macro writes is not reported: the user cannot change one use of the macro.
/// The handwritten trait beside it still is.
#[test]
fn single_impl_trait_skips_macro_written_traits() {
    let found = reports(workspace("single_impl_macro", None), "single-impl-trait");
    let keys: Vec<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(keys, ["app::Handwritten"]);
}

#[test]
fn single_impl_trait_skips_extension_traits_and_generic_impls() {
    let found = reports(workspace("prec_traits", None), "single-impl-trait");
    let keys: Vec<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(keys, ["app::Lonely"]);
}

#[test]
fn blocking_in_async_lets_io_task_pool_tasks_block() {
    let found = reports(workspace("prec_traits", None), "blocking-in-async");
    let keys: Vec<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(keys, ["app::compute_pool"]);
}

#[test]
fn ident_dead_code_suppression_follows_lint_levels() {
    let found: BTreeSet<(String, bool)> = diagnostics(workspace("ident_dead_code", None))
        .into_iter()
        .map(|diagnostic| {
            let suppressed = diagnostic
                .message
                .contains("suppressed with `#[allow(dead_code)]`");
            (
                format!("{} {}", diagnostic.lint.name(), diagnostic.key),
                suppressed,
            )
        })
        .collect();
    let expected: BTreeSet<(String, bool)> = [
        // Nothing constructs `Engine`: dead by reachability, and its impl's allow does not cover it.
        ("unwired-code deadcode::Engine", false),
        ("unwired-code deadcode::Engine::idle", true),
        ("unwired-code deadcode::bare_allow", true),
        ("unwired-code deadcode::bare_expect", true),
        ("unwired-code deadcode::plain_dead", false),
    ]
    .into_iter()
    .map(|(key, suppressed)| (key.to_owned(), suppressed))
    .collect();
    assert_eq!(found, expected);
}

fn facts_snapshot(dir: &Path, into: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            facts_snapshot(&path, into);
        } else if path.to_string_lossy().ends_with(".korsai.json") || path.ends_with("plan.json") {
            into.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
}

#[test]
fn ident_facts_are_byte_identical_across_clean_runs_and_checkouts() {
    for fixture in ["ident_targets", "walk_nested", "col_locations"] {
        let analyse = |root: PathBuf| {
            let target = root.join("target").join("korsai");
            let configuration = Configuration {
                root,
                ..Configuration::default()
            };
            run(&configuration).unwrap();
            let mut facts = std::collections::BTreeMap::new();
            facts_snapshot(&target, &mut facts);
            facts
                .into_iter()
                .map(|(path, bytes)| (path.strip_prefix(&target).unwrap().to_path_buf(), bytes))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let first = analyse(workspace(fixture, None));
        let second = analyse(workspace(fixture, None));
        assert!(
            first.len() > 1,
            "{fixture}: no facts written: {:?}",
            first.keys()
        );
        let differing: Vec<&PathBuf> = first
            .iter()
            .filter(|(path, bytes)| second.get(*path) != Some(*bytes))
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            first.keys().collect::<Vec<_>>(),
            second.keys().collect::<Vec<_>>()
        );
        assert!(
            differing.is_empty(),
            "{fixture}: facts differ between checkouts: {differing:?}"
        );
    }
}

#[test]
fn ident_crate_root_allow_is_reported_once_at_the_attribute() {
    // A bare crate-root `#![allow(dead_code)]` / `#![allow(unused)]` keeps the items out of
    // `unwired-code` one by one, but is reported once at the attribute when it hides any
    // production-unreferenced item. A reason, `cfg_attr`, or a non-root module-level allow stays
    // silent, and a bare root allow that hides nothing is not reported.
    let diagnostics = diagnostics(workspace("ident_crate_allow", None));
    let found: BTreeSet<String> = diagnostics
        .iter()
        .map(|diagnostic| format!("{} {}", diagnostic.lint.name(), diagnostic.key))
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "unwired-code bare/src/lib.rs#![allow(dead_code)]".to_owned(),
            "unwired-code tool/src/main.rs#![allow(dead_code)]".to_owned(),
        ])
    );
    let bare = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.key.starts_with("bare/"))
        .unwrap();
    assert_eq!(
        bare.message,
        "crate-level `#![allow(dead_code)]` without a reason hides 12 unreferenced items"
    );
    let location = bare.location.as_ref().unwrap();
    assert_eq!(
        (location.file.as_str(), location.line),
        ("bare/src/lib.rs", 1)
    );
    let hidden: Vec<&String> = bare
        .evidence
        .iter()
        .filter(|note| note.starts_with("hidden: "))
        .collect();
    assert_eq!(hidden.len(), 10);
    assert_eq!(hidden[0], "hidden: `bare::dead_00`");
    assert!(bare.evidence.contains(&"and 2 more".to_owned()));
    assert!(
        !bare
            .evidence
            .iter()
            .any(|note| note.contains("module_level"))
    );
    let tool = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.key.starts_with("tool/"))
        .unwrap();
    assert_eq!(tool.evidence[0], "hidden: `tool::leftover`");
}

fn configured_keys(configuration: &Configuration) -> BTreeSet<String> {
    keyed(&run(configuration).unwrap())
}

fn keyed(found: &[korsai::Diagnostic]) -> BTreeSet<String> {
    found
        .iter()
        .map(|diagnostic| format!("{} {}", diagnostic.lint.name(), diagnostic.key))
        .collect()
}

fn failure(configuration: &Configuration) -> String {
    match run(configuration) {
        Ok(diagnostics) => panic!(
            "expected a failure, found {} diagnostics",
            diagnostics.len()
        ),
        Err(error) => error.to_string(),
    }
}

fn facts_files(root: &Path) -> Vec<PathBuf> {
    let mut facts = std::collections::BTreeMap::new();
    facts_snapshot(&root.join("target/korsai"), &mut facts);
    facts
        .into_keys()
        .filter(|path| !path.ends_with("plan.json"))
        .collect()
}

#[test]
fn build_failure_is_an_error_even_with_facts_of_an_earlier_run() {
    let root = workspace("clean", None);
    let configuration = Configuration {
        root: root.clone(),
        ..Configuration::default()
    };
    let lib = root.join("src/lib.rs");
    fs::write(
        &lib,
        "pub fn helper() -> u32 {\n    1\n}\n\nfn dead() -> u32 {\n    2\n}\n",
    )
    .unwrap();
    assert_eq!(
        configured_keys(&configuration),
        BTreeSet::from(["unwired-code clean::dead".to_owned()])
    );
    assert_ne!(facts_files(&root), Vec::<PathBuf>::new());

    fs::write(&lib, "pub fn helper() -> u32 {\n    \"one\"\n}\n").unwrap();
    // rustc writes paths with the platform's separator.
    let error = failure(&configuration).replace('\\', "/");
    assert!(error.contains("cargo check failed"), "{error}");
    assert!(error.contains("error[E0308]: mismatched types"), "{error}");
    assert!(error.contains("src/lib.rs:2:5"), "{error}");
    assert!(!error.contains("warning"), "{error}");

    fs::write(&lib, "pub fn helper() -> u32 {\n    1\n}\n").unwrap();
    assert_eq!(configured_keys(&configuration), BTreeSet::new());
}

#[test]
fn deny_warnings_does_not_stop_the_analysis() {
    let root = workspace("build_deny_warnings", None);
    assert_eq!(
        keys(root),
        BTreeSet::from(["unwired-code denied::never_called".to_owned()])
    );
}

#[test]
fn cargo_lock_stays_untouched() {
    let absent = workspace("clean", None);
    assert_eq!(keys(absent.clone()), BTreeSet::new());
    assert!(!absent.join("Cargo.lock").exists());
    assert!(absent.join("target/korsai/Cargo.lock").is_file());

    let present = workspace("clean", None);
    let lock = "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 3\n\n[[package]]\nname = \"clean\"\nversion = \"0.1.0\"\n";
    fs::write(present.join("Cargo.lock"), lock).unwrap();
    assert_eq!(keys(present.clone()), BTreeSet::new());
    assert_eq!(
        fs::read_to_string(present.join("Cargo.lock")).unwrap(),
        lock
    );
}

#[test]
fn stale_or_missing_facts_are_regenerated() {
    let root = workspace("module_cycle", None);
    let expected = BTreeSet::from(["module-cycle net::kinds,net::socket".to_owned()]);
    assert_eq!(keys(root.clone()), expected);

    // Facts of another wire version, gutted: trusting them would report nothing.
    let files = facts_files(&root);
    for file in &files {
        let mut facts: korsai::wire::CrateFacts =
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(facts.wire_version, korsai::wire::WIRE_VERSION);
        facts.wire_version = 0;
        facts.items.clear();
        facts.references = korsai::wire::References::default();
        fs::write(file, serde_json::to_vec(&facts).unwrap()).unwrap();
    }
    assert_eq!(keys(root.clone()), expected);
    for file in &files {
        let facts: korsai::wire::CrateFacts =
            serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(facts.wire_version, korsai::wire::WIRE_VERSION);
    }

    // Cargo still considers every unit fresh, but the facts are gone.
    for file in &files {
        fs::remove_file(file).unwrap();
    }
    assert_eq!(keys(root.clone()), expected);
    assert_eq!(facts_files(&root), files);
}

#[test]
fn one_target_compiled_twice_uses_the_normal_and_target_build() {
    let expected = BTreeSet::from([
        "dependency-for-one-item app -> table".to_owned(),
        "unwired-code table::runtime_only_unused".to_owned(),
    ]);
    let root = workspace("build_variants", None);
    assert_eq!(keys(root.clone()), expected);
    let cross = Configuration {
        root,
        target: Some(env!("KORSAI_HOST").to_owned()),
        ..Configuration::default()
    };
    assert_eq!(configured_keys(&cross), expected);
}

#[test]
fn bench_without_harness_has_facts() {
    let root = workspace("bench_no_harness", None);
    assert_eq!(keys(root), BTreeSet::new());
}

#[test]
fn excluded_packages_need_not_compile() {
    let root = workspace("build_exclude", None);
    let mut configuration = Configuration {
        root,
        ..Configuration::default()
    };
    let partial = korsai::check(&configuration).unwrap().partial.unwrap();
    assert_eq!(partial.failed, ["broken"]);
    let errors = partial.errors.replace('\\', "/");
    assert!(errors.contains("broken/src/lib.rs"), "{errors}");
    configuration.exclude = vec!["broken".to_owned()];
    assert_eq!(
        configured_keys(&configuration),
        BTreeSet::from([
            "unwired-code good::never_called".to_owned(),
            "unwired-code good::used".to_owned(),
        ])
    );
}

/// A package that does not compile (its build script fails, as without `protoc`) leaves the
/// others analyzed by the rules that judge code where it is written. The rules that need the
/// whole workspace do not run: the missing package may use what looks unused. Nothing is
/// recorded or fixed from a part, and `run`, which returns only findings, fails.
#[test]
fn partial_build_reports_what_compiled() {
    let root = workspace("build_partial", None);
    let mut configuration = Configuration {
        root,
        ..Configuration::default()
    };
    let report = korsai::check(&configuration).unwrap();
    assert_eq!(
        keyed(&report.diagnostics),
        BTreeSet::from(["silent-error core_lib::cleanup".to_owned()])
    );
    let partial = report.partial.unwrap();
    assert_eq!(partial.failed, ["proto"]);
    assert!(partial.skipped.contains(&korsai::Lint::UnwiredCode));
    assert!(!partial.skipped.contains(&korsai::Lint::SilentError));
    assert!(
        partial.errors.contains("could not find `protoc`"),
        "{}",
        partial.errors
    );
    let message = partial.to_string();
    assert!(
        message.starts_with("cargo check failed for `proto`, so the results are partial"),
        "{message}"
    );

    let fixing = korsai::Fixing {
        dry_run: true,
        allow_dirty: true,
    };
    let error = korsai::fix(&configuration, fixing).unwrap_err().to_string();
    assert!(error.contains("cannot fix the workspace"), "{error}");
    assert!(failure(&configuration).contains("cannot analyze the workspace"));
    configuration.write_baseline = Some(configuration.root.join("baseline.json"));
    assert!(failure(&configuration).contains("cannot record a baseline"));
}

#[test]
fn other_codegen_backends_are_overridden() {
    let build_script = "fn main() {\n    println!(\"cargo::rerun-if-changed=build.rs\");\n}\n";
    let config = workspace("clean", None);
    fs::write(config.join("build.rs"), build_script).unwrap();
    fs::create_dir_all(config.join(".cargo")).unwrap();
    fs::write(
        config.join(".cargo/config.toml"),
        "[unstable]\ncodegen-backend = true\n\n[profile.dev]\ncodegen-backend = \"cranelift\"\n",
    )
    .unwrap();
    assert_eq!(keys(config), BTreeSet::new());

    let manifest = workspace("clean", None);
    fs::write(manifest.join("build.rs"), build_script).unwrap();
    let cargo_toml = fs::read_to_string(manifest.join("Cargo.toml")).unwrap();
    fs::write(
        manifest.join("Cargo.toml"),
        format!(
            "cargo-features = [\"codegen-backend\"]\n\n{cargo_toml}\n[profile.dev]\ncodegen-backend = \"cranelift\"\n\n[profile.test]\ncodegen-backend = \"cranelift\"\n"
        ),
    )
    .unwrap();
    assert_eq!(keys(manifest), BTreeSet::new());
}

#[test]
fn missing_target_std_points_to_setup() {
    let configuration = Configuration {
        root: workspace("clean", None),
        target: Some("riscv32imc-unknown-none-elf".to_owned()),
        ..Configuration::default()
    };
    let error = failure(&configuration);
    assert!(
        error.contains("korsai setup --target riscv32imc-unknown-none-elf"),
        "{error}"
    );
}

#[test]
fn exclude_and_setup_target_options() {
    let args = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let (request, configuration) = korsai::parse(args("--exclude a,b --exclude=c .")).unwrap();
    assert_eq!(request, korsai::Request::Run);
    assert_eq!(configuration.exclude, ["a", "b", "c"]);
    let (request, configuration) =
        korsai::parse(args("setup --target wasm32-unknown-unknown")).unwrap();
    assert_eq!(request, korsai::Request::Setup);
    assert_eq!(
        configuration.target.as_deref(),
        Some("wasm32-unknown-unknown")
    );
    korsai::parse(args("setup somewhere")).unwrap_err();
}

mod incremental;
mod models;
mod neighbours;
mod offload;
mod other_builds;
mod since;
mod units;
mod ux;

fn located(found: &[korsai::Diagnostic]) -> BTreeSet<(String, String, String)> {
    found
        .iter()
        .map(|diagnostic| {
            let at = diagnostic.location.as_ref().map_or_else(String::new, |at| {
                format!("{}:{}:{}", at.file, at.line, at.column)
            });
            (
                diagnostic.lint.name().to_owned(),
                diagnostic.key.clone(),
                at,
            )
        })
        .collect()
}

#[test]
fn walk_nested_functions_do_not_inherit_drop_saturating_or_async() {
    let found = diagnostics(workspace("walk_nested", None));
    // The discards in `Session::drop`, `saturating_clamped` and directly in `Journal::drop` and
    // `saturating_total` are exempt; those in the functions nested in them are not, and belong
    // to the enclosing item. `read_config` is not async, so `serve` blocks nothing.
    let expected = [
        (
            "silent-error",
            "walk_nested::<Journal as Drop>::drop",
            "src/lib.rs:31:13",
        ),
        (
            "silent-error",
            "walk_nested::saturating_total",
            "src/lib.rs:50:16",
        ),
    ]
    .map(|(lint, key, at)| (lint.to_owned(), key.to_owned(), at.to_owned()));
    let found: BTreeSet<_> = located(&found)
        .into_iter()
        .filter(|(lint, _, _)| lint != "unwired-code" && lint != "stringly-error")
        .collect();
    assert_eq!(found, BTreeSet::from(expected));
}

#[test]
fn col_locations_point_at_names_calls_and_arms() {
    let root = workspace("col_locations", None);
    let found = located(&diagnostics(root.clone()));
    let expected = [
        // At the name, not at the doc comment or attributes above it.
        (
            "stringly-error",
            "col_locations::stringly",
            "src/lib.rs:21:8",
        ),
        // At the arm that drops the error, not at the `match`.
        (
            "silent-error",
            "col_locations::arm_dropped",
            "src/lib.rs:28:9",
        ),
        // At the call that drops the error, not at the start of the chain.
        ("silent-error", "col_locations::chained", "src/lib.rs:35:10"),
        (
            "silent-error",
            "col_locations::discarded_ok",
            "src/lib.rs:39:13",
        ),
        (
            "blocking-in-async",
            "col_locations::blocking",
            "src/lib.rs:43:18",
        ),
        ("unwired-code", "col_locations::Mode", "src/lib.rs:48:6"),
        (
            "single-impl-trait",
            "col_locations::Shape",
            "src/lib.rs:55:7",
        ),
        (
            "time-in-test",
            "col_locations::tests::waits",
            "src/lib.rs:74:9",
        ),
    ]
    .map(|(lint, key, at)| (lint.to_owned(), key.to_owned(), at.to_owned()));
    assert_eq!(found, BTreeSet::from(expected));

    // Members are located at their own names: variants and trait methods not at the enum or
    // trait, a tuple field at its type.
    let mut facts = std::collections::BTreeMap::new();
    facts_snapshot(&root.join("target").join("korsai"), &mut facts);
    let mut members = BTreeSet::new();
    for (path, bytes) in &facts {
        if path.ends_with("plan.json") {
            continue;
        }
        let crate_facts: korsai::wire::CrateFacts = serde_json::from_slice(bytes).unwrap();
        for item in &crate_facts.items {
            if ["Mode::", "Shape::", "Config::", "Pair::"]
                .iter()
                .any(|prefix| item.key.name.starts_with(prefix))
            {
                members.insert((
                    item.key.name.clone(),
                    u64::from(item.line),
                    u64::from(item.column),
                ));
            }
        }
    }
    let expected = [
        ("Mode::Fast", 49, 5),
        ("Mode::Slow", 51, 5),
        ("Shape::area", 56, 8),
        ("Config::name", 60, 9),
        ("Config::retries", 61, 16),
        ("Pair::0", 64, 21),
        ("Pair::1", 64, 25),
    ]
    .map(|(name, line, column)| (name.to_owned(), line, column));
    assert_eq!(members, BTreeSet::from(expected));
}

#[test]
fn constructs_are_underlined_to_their_end_and_quoted_in_evidence() {
    // Constructs end where the driver measured them, and their evidence quotes them without
    // repeating the location; names are measured by the output instead.
    let report = korsai::check(&Configuration {
        root: workspace("col_locations", None),
        ..Configuration::default()
    })
    .unwrap();
    let ends: BTreeSet<(String, String, String)> = report
        .diagnostics
        .iter()
        .filter_map(|diagnostic| {
            let (line, column) = diagnostic.location.as_ref()?.end?;
            Some((
                diagnostic.key.clone(),
                format!("{line}:{column}"),
                diagnostic.evidence[0].clone(),
            ))
        })
        .collect();
    let drops = |code: &str| {
        format!("`{code}` drops a `FetchError` without returning, logging or explaining it")
    };
    let expected = [
        (
            "col_locations::arm_dropped",
            "28:44",
            drops("Err(_) => return Default::default()"),
        ),
        (
            "col_locations::chained",
            "35:29",
            drops("fetch().map(|value| value + 1).unwrap_or_default()"),
        ),
        ("col_locations::discarded_ok", "39:17", drops("fetch().ok()")),
        (
            "col_locations::blocking",
            "43:43",
            "`std::fs::read` holds the executor thread until it returns, so other tasks on it wait"
                .to_owned(),
        ),
        (
            "col_locations::tests::waits",
            "74:64",
            "`std::thread::sleep` waits in real time, so the test takes that long and races what it waits for"
                .to_owned(),
        ),
    ]
    .map(|(key, end, evidence)| (key.to_owned(), end.to_owned(), evidence));
    assert_eq!(ends, BTreeSet::from(expected));
}

#[test]
fn persisted_hashes_are_pinned() {
    // FNV-1a's published value for "a": the hash does not depend on the Rust release.
    assert_eq!(
        korsai::wire::StableHash::new().bytes(b"a").finish(),
        0xaf63_dc4c_8601_ec8c
    );
}

/// The functions of `source` whose name starts with `prefix`.
fn functions(source: &str, prefix: &str) -> BTreeSet<String> {
    source
        .lines()
        .filter_map(|line| line.split_once("fn ")?.1.split_once('('))
        .map(|(name, _)| name.to_owned())
        .filter(|name| name.starts_with(prefix))
        .collect()
}

/// The functions that the findings are in, by the subject at the start of their key.
fn reported_functions(found: &[korsai::Diagnostic]) -> BTreeSet<String> {
    found
        .iter()
        .filter_map(|d| d.key.split(' ').next()?.rsplit("::").next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn needless_clone_reports_copies_that_a_reference_could_replace() {
    let root = workspace("needless_clone", None);
    let source = fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let rule = korsai::Lint::NeedlessClone;
    let found = only_found("needless_clone", None, rule);
    assert_eq!(reported_functions(&found), functions(&source, "found_"));

    let tables = report(
        &found,
        "needless_clone::Database::found_other_field_changes self.tables",
    );
    assert_eq!(
        tables.message,
        "`needless_clone::Database::found_other_field_changes` copies `self.tables` only to read it"
    );
    assert_eq!(
        tables.evidence,
        [
            "the copy is a `HashMap<String, Table>`, which owns heap memory",
            "nothing changes, moves or drops `self.tables` while the copy is in use, so the borrow checker accepts a reference",
        ]
    );
    assert_eq!(tables.fix, "borrow it: `let tables = &self.tables;`");

    let schema = report(
        &found,
        "needless_clone::Database::found_one_field self.schema",
    );
    assert_eq!(
        schema.message,
        "`needless_clone::Database::found_one_field` copies all of `self.schema` to use only `keys`"
    );
    assert_eq!(schema.evidence[1], "nothing uses its copy of `rows`");
    assert_eq!(schema.fix, "copy only `keys` out of `self.schema`");

    let text = report(&found, "needless_clone::found_text name");
    assert_eq!(text.fix, "borrow it: `let name = name;`");
    let array = report(&found, "needless_clone::found_array numbers");
    assert_eq!(array.fix, "borrow it: `let numbers = &numbers[..];`");
    let base = report(&found, "needless_clone::found_struct_base effect");
    assert_eq!(base.fix, "use `*effect` in place of the copy");
    let long = found
        .iter()
        .find(|d| d.key.contains("found_long_expression"))
        .unwrap();
    assert_eq!(long.fix, "let `copy` borrow the original instead");
    let behind_mut = report(&found, "needless_clone::found_behind_mut names");
    assert_eq!(behind_mut.fix, "borrow it: `let snapshot = &*names;`");
    let looped = report(&found, "needless_clone::found_in_a_loop prefix");
    assert_eq!(
        looped.evidence.last().map(String::as_str),
        Some("a loop makes the copy again on every turn")
    );
}

#[test]
fn needless_owned_param_reports_values_copied_only_to_be_read() {
    let root = workspace("needless_owned_param", None);
    let source = fs::read_to_string(root.join("src/main.rs")).unwrap();
    let rule = korsai::Lint::NeedlessOwnedParam;
    let found = only_found("needless_owned_param", None, rule);
    let expected = functions(&source, "found_");
    let reported: BTreeSet<String> = found
        .iter()
        .filter_map(|d| d.key.split('(').next()?.rsplit("::").next())
        .map(str::to_owned)
        .collect();
    assert_eq!(reported, expected);

    let text = report(&found, "needless_owned_param::found_text(name)");
    assert_eq!(
        text.message,
        "`needless_owned_param::found_text` takes `name: String` but only reads it, and 2 calls copy a value for it"
    );
    assert_eq!(
        text.fix,
        "take `name: &str` and drop the copies at the calls"
    );
    assert!(
        text.evidence[1].ends_with("copies `\"b\"` for this call"),
        "{text:?}"
    );
    let fix = |key: &str| {
        report(&found, &format!("needless_owned_param::{key}"))
            .fix
            .split('`')
            .nth(1)
            .unwrap()
            .to_owned()
    };
    assert_eq!(fix("found_list(names)"), "names: &[String]");
    assert_eq!(fix("found_needs_the_vector(names)"), "names: &Vec<String>");
    assert_eq!(fix("found_option(name)"), "name: Option<&str>");
    assert_eq!(fix("found_path(path)"), "path: &Path");
    assert_eq!(fix("found_struct(settings)"), "settings: &Settings");
}

#[test]
fn unshared_pointer_reports_reference_counts_that_stay_at_one() {
    let rule = korsai::Lint::UnsharedPointer;
    let found = only_found("unshared_pointer", None, rule);
    let types: BTreeSet<&str> = found
        .iter()
        .filter_map(|d| d.key.strip_prefix("app::main "))
        .collect();
    // Not reported: pointers that are cloned here, in another crate, in a test, by a derived
    // `Clone`, with a closure, through `T: Clone` or under the name `Arc<G>`, and those with a
    // `Weak`, compared by address, unwrapped, given to the standard library or used as `self`.
    assert_eq!(
        types,
        BTreeSet::from([
            "Arc<Disk>",
            "Arc<FoundByAClosure>",
            "Arc<FoundInAGenericSlot>",
            "Arc<FoundInAThread>",
            "Arc<Mutex<FoundRegistry>>",
            "Rc<FoundSettings>",
            "Rc<RefCell<FoundNode>>",
            "Rc<closure>",
        ])
    );
    // The clones of the others are in the implementations that a trait leads to.
    let hidden: BTreeSet<&str> = found
        .iter()
        .filter_map(|d| d.key.strip_prefix("app::hidden::total "))
        .collect();
    assert_eq!(
        hidden,
        BTreeSet::from(["Rc<FoundBehindATrait>", "Rc<FoundInAnyClosure>"])
    );
    // An object is shared when code clones it, whatever the trait takes for its parameters, or
    // clones a pointer that becomes one. The pointers beside that one are then shared as well,
    // but not what else they become.
    let objects: BTreeSet<&str> = found
        .iter()
        .filter_map(|d| d.key.strip_prefix("app::objects::"))
        .collect();
    assert_eq!(
        objects,
        BTreeSet::from([
            "sunk Arc<FoundAsAGenericSink<E>>",
            "total Arc<FoundBesideAnUnshared>",
        ])
    );
    assert_eq!(found.len(), types.len() + hidden.len() + objects.len());
    let settings = report(&found, "app::main Rc<FoundSettings>");
    assert_eq!(
        settings.message,
        "`app::main` makes an `Rc<FoundSettings>` that never gets a second owner"
    );
    assert_eq!(
        settings.evidence,
        [
            "no code of the workspace, tests included, clones an `Rc<FoundSettings>`, takes a `Weak` to it or hands it to code that may"
        ]
    );
    assert_eq!(
        settings.fix,
        "hold the `FoundSettings` itself, or a `Box` of it where it needs a pointer"
    );
}

/// rustc rejects a type that holds ever larger ones of its kind. korsai looks at the code before
/// rustc does, and has to come to an end to say so.
#[test]
fn type_that_grows_without_end_is_an_error() {
    let root = scratch("endless-type");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"endless\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "use std::sync::Arc;

pub struct Tree<T>(pub T, pub Option<Box<Tree<(T, T)>>>);

impl<T: Clone> Clone for Tree<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), None)
    }
}

pub fn read(tree: &Tree<Arc<String>>) -> usize {
    let copy = tree.clone();
    copy.0.len()
}
",
    )
    .unwrap();
    let (_, configuration) = korsai::parse([root.display().to_string()]).unwrap();
    let error = korsai::check(&configuration).unwrap_err().to_string();
    assert!(error.contains("E0320"), "{error}");
}

/// rustc does not look again at a function that did not change, but its findings stay.
#[test]
fn needless_clone_survives_an_incremental_build() {
    let root = workspace("needless_clone", None);
    let rule = "needless-clone";
    let count = |root: &Path| {
        keys(root.to_path_buf())
            .iter()
            .filter(|key| key.starts_with(rule))
            .count()
    };
    let before = count(&root);
    let path = root.join("src/lib.rs");
    let source = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{source}\npub fn added() {{}}\n")).unwrap();
    assert!(before > 0);
    assert_eq!(count(&root), before);
}

#[test]
fn log_and_swallow_reports_logged_errors_that_continue_as_success() {
    let all = diagnostics(workspace("swallow_log", None));
    // The fixture's discards all log: none is `silent-error`'s.
    assert!(
        all.iter().all(|d| d.lint.name() != "silent-error"),
        "{all:?}"
    );
    let found: Vec<korsai::Diagnostic> = all
        .into_iter()
        .filter(|d| d.lint.name() == "log-and-swallow")
        .collect();
    let mut places = BTreeSet::new();
    for diagnostic in &found {
        let location = diagnostic.location.clone().unwrap();
        assert!(
            places.insert((location.file, location.line)),
            "{diagnostic:?}"
        );
    }
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    let expected = BTreeSet::from([
        "swallow_log::async_refresh std::fs::remove_file",
        "swallow_log::cached_names std::fs::read_to_string",
        "swallow_log::handlers::handle_upload std::fs::write",
        "swallow_log::if_let_ok_else std::fs::read_to_string",
        "swallow_log::load_config std::fs::read_to_string",
        "swallow_log::ok_statement std::fs::remove_file",
        "swallow_log::or_else_default std::fs::read_to_string",
        "swallow_log::read_settings std::fs::read_to_string",
        "swallow_log::retries std::fs::read_to_string",
        "swallow_log::save_state std::fs::write",
        "swallow_log::silent_error_territory std::fs::read_to_string",
        "swallow_log::sync_state std::fs::read_to_string",
    ]);
    // Not reported: logs then propagates, `()` and `Option` functions, `Drop`, callbacks,
    // loops, retries, exits, extra handling, intent comments, channel sends, local macros,
    // debug-level logs, `&str` reasons, fallbacks after an early success return, failures
    // returned as data, and tests.
    assert_eq!(keys, expected);

    let load = report(&found, "swallow_log::load_config std::fs::read_to_string");
    assert_eq!(
        load.message,
        "`swallow_log::load_config` logs the `std::io::Error` from `std::fs::read_to_string` and returns `Ok(Config::default())`"
    );
    assert_eq!(load.location.as_ref().map(|l| l.line), Some(45));
    assert_eq!(
        load.evidence,
        [
            "the `Err` arm only calls `log::warn!`, then returns `Ok(Config::default())`",
            "it returns `Result`, so `?` could have passed the error on",
        ]
    );
    let refresh = report(&found, "swallow_log::async_refresh std::fs::remove_file");
    assert_eq!(
        refresh.evidence[1],
        "it returns `Result`, so `?` could have passed the error on"
    );
}

#[test]
fn error_source_erasure_reports_conversions_to_text() {
    let found = reports(workspace("erasure_map_err", None), "error-source-erasure");
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    let expected = BTreeSet::from([
        "erasure_map_err::boxed std::fs::read_to_string",
        "erasure_map_err::generic value",
        "erasure_map_err::parse_port str::parse",
        "erasure_map_err::read_anyhow std::fs::read_to_string",
        "erasure_map_err::read_anyhow_msg std::fs::read_to_string",
        "erasure_map_err::read_to_string_lossy std::fs::read_to_string",
        "erasure_map_err::read_with_format std::fs::read_to_string",
        "erasure_map_err::struct_field std::fs::read",
    ]);
    // Not reported: the error kept (`map_err(AppError::Io)`, `anyhow!(e)`, `.with_context`,
    // `io::Error::other`), `String` and text-only targets, foreign text-only targets,
    // sources that are no `Error` (`String`, `()`), `map_err(|_| ..)`, an explaining comment,
    // `{e:#}` of an `anyhow::Error`, sources that are not `Send + Sync + 'static`, and tests.
    assert_eq!(keys, expected);

    let anyhow = report(
        &found,
        "erasure_map_err::read_anyhow std::fs::read_to_string",
    );
    assert_eq!(
        anyhow.message,
        "`erasure_map_err::read_anyhow` turns the `std::io::Error` from `std::fs::read_to_string` into text with `anyhow::anyhow!`, dropping its `source()` chain"
    );
    assert_eq!(
        anyhow.evidence[1],
        "`anyhow::Error` keeps the cause chain with `.context(..)` / `.with_context(..)`"
    );
    let lossy = report(
        &found,
        "erasure_map_err::read_to_string_lossy std::fs::read_to_string",
    );
    assert_eq!(
        lossy.evidence,
        [
            "`map_err` only uses the error through `to_string()` to build the `AppError`",
            "`AppError::Io` holds a `std::io::Error`, so `AppError` can carry a source",
        ]
    );
}

#[test]
fn detached_fallible_task_reports_dropped_handles_of_fallible_tasks() {
    let found = reports(workspace("task_detached", None), "detached-fallible-task");
    let sites: BTreeSet<(&str, u32)> = found
        .iter()
        .map(|diagnostic| {
            (
                diagnostic.key.as_str(),
                diagnostic.location.as_ref().unwrap().line,
            )
        })
        .collect();
    assert_eq!(
        sites,
        BTreeSet::from([
            ("task_detached::statement_spawn", 43),
            ("task_detached::let_underscore", 50),
            ("task_detached::unused_binding", 54),
            ("task_detached::runtime_handle", 58),
            ("task_detached::thread_statement", 62),
            ("task_detached::builder_question_mark", 66),
            ("task_detached::dropped_explicitly", 73),
            ("task_detached::option_as_failure", 77),
            ("task_detached::branch_values", 86),
            ("task_detached::branch_values", 88),
            ("task_detached::detached_task", 97),
        ])
    );
    let message = |key: &str| report(&found, key).message.as_str();
    assert_eq!(
        message("task_detached::let_underscore"),
        "`tokio::spawn` in `task_detached::let_underscore` detaches a task returning `Result<(), SyncError>`: \
         its handle is discarded by `let _ =`, so the error is never seen"
    );
    assert!(
        message("task_detached::unused_binding")
            .contains("bound to `_handle`, which is never used")
    );
    assert!(
        message("task_detached::runtime_handle")
            .starts_with("`tokio::runtime::Handle::spawn_blocking`")
    );
    assert!(
        message("task_detached::builder_question_mark")
            .starts_with("`std::thread::Builder::spawn`")
    );
    assert!(message("task_detached::dropped_explicitly").contains("passed to `drop`"));
    assert!(message("task_detached::detached_task").contains("detached by `.detach()`"));
    assert!(
        report(&found, "task_detached::let_underscore")
            .evidence
            .iter()
            .any(|note| note.starts_with("the task runs `Worker::run`"))
    );
    assert!(
        report(&found, "task_detached::option_as_failure")
            .evidence
            .iter()
            .any(|note| note
                .starts_with("src/main.rs:78: the task gives up with `?` on an `Option`"))
    );
}

#[test]
fn fake_implementation_reports_reachable_constant_stubs_that_ignore_parameters() {
    let found = reports(workspace("stub_fake", None), "fake-implementation");
    let keys: BTreeSet<&str> = found
        .iter()
        .map(|diagnostic| diagnostic.key.as_str())
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "stub_fake::billing::Gateway::charge",
            "stub_fake::<Level as FromStr>::from_str",
            "stub_fake::fetch_prices",
            "stub_fake::load_config",
            "stub_fake::send_email",
            "stub_fake::store::<PostgresRepository as Repository>::save",
            "stub_fake::validate_signature",
        ])
    );
    let send = report(&found, "stub_fake::send_email");
    assert_eq!(
        send.message,
        "`stub_fake::send_email` ignores `to`, `subject`, `body` and always returns `Ok(())`"
    );
    assert_eq!(send.location.as_ref().unwrap().line, 55);
    assert_eq!(
        send.evidence,
        [
            "its comment calls it a placeholder: \"In a real implementation, this would talk to the SMTP relay.\""
        ]
    );
    assert_eq!(
        send.legit_if,
        "returning `Ok(())` is the intended behavior, such as a deliberate no-op; then reword the comment to say so instead of calling it a placeholder, or add `// korsai-ignore[fake-implementation]: <reason>`"
    );
    assert_eq!(
        report(&found, "stub_fake::billing::Gateway::charge").message,
        "`stub_fake::billing::Gateway::charge` ignores `amount_cents`, `card_token` and always returns `Ok(String::new())`"
    );
    assert!(
        report(
            &found,
            "stub_fake::store::<PostgresRepository as Repository>::save"
        )
        .evidence
        .iter()
        .any(|note| note.contains("TODO: persist to postgres"))
    );
}

#[test]
fn log_and_swallow_reports_the_main_effect_of_result_functions_only() {
    let found = diagnostics(workspace("swallow_main", None));
    let keys = |lint: &str| -> BTreeSet<String> {
        found
            .iter()
            .filter(|d| d.lint.name() == lint)
            .map(|d| d.key.clone())
            .collect()
    };
    assert_eq!(
        keys("log-and-swallow"),
        BTreeSet::from(
            [
                "swallow_main::Feeds::sync std::fs::write",
                "swallow_main::errors_section std::fs::write",
                "swallow_main::logged_default std::fs::read_to_string",
                "swallow_main::logged_fallback std::fs::read_to_string",
                "swallow_main::logged_ok_statement std::fs::remove_file",
                "swallow_main::nested_arm std::fs::read_to_string",
                "swallow_main::or_else_then_question std::fs::read_to_string",
            ]
            .map(str::to_owned)
        )
    );
    // Not reported: a nested arm that re-raises, an `Option` function, a comment in the
    // branch or above the statement, a doc comment saying what a failure does, a step
    // followed by more fallible work, a conditional step, a `Result` made beside one that is
    // propagated later, and a debug-level log (by either rule).
    assert_eq!(
        keys("silent-error"),
        BTreeSet::from([
            "swallow_main::silent_default".to_owned(),
            "swallow_main::silent_discard".to_owned()
        ])
    );

    let nested = report(&found, "swallow_main::nested_arm std::fs::read_to_string");
    assert_eq!(
        nested.message,
        "`swallow_main::nested_arm` logs the `std::io::Error` from `std::fs::read_to_string` and returns `Ok(0)`"
    );
    let logged = report(
        &found,
        "swallow_main::logged_default std::fs::read_to_string",
    );
    assert_eq!(
        logged.evidence,
        [
            "the `map_err` closure before `.unwrap_or_default()` only calls `log::warn!`, then continues with `Default::default()`",
            "it returns `Result`, so `?` could have passed the error on",
        ]
    );
}

#[test]
fn error_source_erasure_reports_err_branches_methods_and_foreign_constructors() {
    let found = reports(workspace("erasure_arms", None), "error-source-erasure");
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    let expected = BTreeSet::from([
        "erasure_arms::arm_anyhow std::fs::read_to_string",
        "erasure_arms::arm_bail std::fs::read_to_string",
        "erasure_arms::arm_prints std::fs::read_to_string",
        "erasure_arms::arm_return std::fs::read_to_string",
        "erasure_arms::foreign_custom std::fs::read_to_string",
        "erasure_arms::foreign_into std::fs::read_to_string",
        "erasure_arms::if_let_err std::fs::remove_file",
        "erasure_arms::method_result read_at",
    ]);
    // Not reported: an arm that keeps the error, one that builds no `Err(..)` from the text,
    // a `String` target, an explaining comment, `{e:#}` of an `anyhow::Error`, data read off
    // the error by a method, text worked on by a function first, and a foreign type with no
    // constructor taking an error.
    assert_eq!(keys, expected);

    let arm = report(&found, "erasure_arms::arm_bail std::fs::read_to_string");
    assert_eq!(
        arm.evidence,
        [
            "the `Err` arm only uses the error through `anyhow::bail!` to build the `anyhow::Error`",
            "`anyhow::Error` keeps the cause chain with `.context(..)` / `.with_context(..)`",
        ]
    );
    let custom = report(
        &found,
        "erasure_arms::foreign_custom std::fs::read_to_string",
    );
    assert_eq!(
        custom.evidence[1],
        "`foreign::Kind::custom` builds it from the error itself"
    );
    let into = report(&found, "erasure_arms::foreign_into std::fs::read_to_string");
    assert_eq!(
        into.evidence[1],
        "`foreign::Wrapped::new` builds it from the error itself"
    );
    let method = report(&found, "erasure_arms::method_result read_at");
    assert_eq!(
        method.message,
        "`erasure_arms::method_result` turns the `AtPath` from `read_at` into text with `anyhow::anyhow!`, dropping its `source()` chain"
    );
}

#[test]
fn detached_fallible_task_follows_bound_moved_and_collected_handles() {
    let found = reports(workspace("task_handles", None), "detached-fallible-task");
    let sites: std::collections::BTreeMap<(&str, u32, u32), &str> = found
        .iter()
        .map(|diagnostic| {
            let location = diagnostic.location.as_ref().unwrap();
            let how = diagnostic
                .message
                .split_once(": its handle is ")
                .and_then(|(_, rest)| rest.strip_suffix(", so the error is never seen"))
                .unwrap();
            (
                (diagnostic.key.as_str(), location.line, location.column),
                how,
            )
        })
        .collect();
    assert_eq!(
        sites,
        std::collections::BTreeMap::from([
            (
                ("task_handles::named_unused", 27, 18),
                "bound to `handle`, which is never used"
            ),
            (
                ("task_handles::named_dropped_later", 31, 18),
                "bound to `handle`, then passed to `drop`"
            ),
            (
                ("task_handles::only_checked", 37, 18),
                "bound to `handle`, which is only used by `.is_finished()`"
            ),
            (
                ("task_handles::pushed_never_joined", 46, 20),
                "pushed into `tasks`, which is only used by `.push()` and `.len()`"
            ),
            (
                ("task_handles::collected_never_joined", 52, 41),
                "collected and bound to `tasks`, which is only used by `.len()`"
            ),
            (
                ("task_handles::moved_then_dropped", 57, 18),
                "bound to `handle`, then bound to `moved`, then passed to `drop`"
            ),
            (
                ("task_handles::tuple_pattern", 63, 23),
                "bound to `first`, which is never used"
            ),
            (
                ("task_handles::tuple_pattern", 63, 47),
                "discarded by a `_` pattern"
            ),
            (
                ("task_handles::shadowed", 67, 18),
                "bound to `handle`, which is never used"
            ),
        ])
    );
}

#[test]
fn fake_implementation_matches_marker_words_log_macros_empty_values_and_platform_cfgs() {
    let found = reports(workspace("stub_shapes", None), "fake-implementation");
    let returns: std::collections::BTreeMap<&str, &str> = found
        .iter()
        .map(|diagnostic| {
            let returns = diagnostic.message.split_once("always returns ").unwrap().1;
            (diagnostic.key.as_str(), returns)
        })
        .collect();
    assert_eq!(
        returns,
        std::collections::BTreeMap::from([
            ("stub_shapes::Feed::archive", "`Ok(())`"),
            ("stub_shapes::Feed::details", "`Value::Null`"),
            ("stub_shapes::Feed::is_banned", "`Ok(false)`"),
            ("stub_shapes::Feed::names", "`Ok(HashMap::new())`"),
            ("stub_shapes::Feed::notify", "`Ok(())`"),
            ("stub_shapes::Feed::price", "`Ok(0.0)`"),
            ("stub_shapes::Feed::quote", "`Some(Quote::default())`"),
            ("stub_shapes::Feed::settle", "`Ok(())`"),
            ("stub_shapes::Feed::status", "`Ok(json!({}))`"),
            ("stub_shapes::Feed::watched", "`BTreeSet::new()`"),
        ])
    );
    assert_eq!(
        report(&found, "stub_shapes::Feed::names").evidence,
        ["its comment calls it a placeholder: \"todo: batch lookup\""]
    );
    assert_eq!(
        report(&found, "stub_shapes::Feed::details").evidence,
        ["its comment calls it a placeholder: \"In production this would call the explorer API.\""]
    );
}

#[test]
fn inert_config_field_output_handlers_and_registries() {
    let rule = korsai::Lint::InertConfigField;
    // A type production code only serializes (a status report) writes every field of the config
    // inside it, nested ones included. `Quote` (read through `serde_json`, not named like
    // configuration) is a protocol message.
    let unserialized = [
        "inert-config-field svc::cli::Cli::dry_run",
        "inert-config-field svc::cli::Command::Serve::workers",
        "inert-config-field svc::protocol::Limits::max_bytes",
    ];
    assert_eq!(
        only("inert_config", Some("status"), rule),
        unserialized.map(str::to_owned).into()
    );
    // Handler parameters (`Json`, `Query`, `Form`, rmcp's `Parameters`, also from a macro) load
    // their type; settings loaded from a store and saved back are judged. A request body not
    // named like configuration, and a local wrapper named `Json`, are not.
    assert_eq!(
        only("inert_handlers", None, rule),
        BTreeSet::from([
            "inert-config-field panel::mcp::PulseArgs::problems".to_owned(),
            "inert-config-field panel::settings::GlobalSettings::gas_cap_pct".to_owned(),
            "inert-config-field panel::settings::NotifySettings::quiet_hours".to_owned(),
            "inert-config-field panel::web::LoginOptions::remember".to_owned(),
            "inert-config-field panel::web::SearchParams::limit".to_owned(),
        ])
    );
    // Without `publish = false`, a library still cannot be published to crates.io without a
    // description and a license; one that names a registry in `publish` can be.
    assert_eq!(
        only("inert_library", Some("undescribed"), rule),
        BTreeSet::from(["inert-config-field settings::Settings::max_connections".to_owned()])
    );
    assert_eq!(
        only("inert_library", Some("registry"), rule),
        BTreeSet::new()
    );
}

#[test]
fn structure_findings_say_why_what_to_change_and_when_it_is_fine() {
    let found = findings_that_say_why(
        [
            workspace("module_cycle", None),
            workspace("tangle", None),
            workspace("field_leak", None),
            workspace("pass_layer", None),
            workspace("impl_away_pos", None),
            layout_workspace(16, 2_001),
        ],
        &[
            "field-leak",
            "impl-away-from-type",
            "long-file",
            "module-cycle",
            "pass-through-layer",
            "silent-error",
            "single-impl-trait",
            "single-instantiation-generic",
            "stringly-error",
            "tangle",
            "unshared-pointer",
            "wide-directory",
        ],
    );
    let fix = &report(&found, "net::kinds,net::socket").fix;
    assert!(
        fix.starts_with("cut the circle where it is thinnest: `"),
        "{fix}"
    );
}

#[test]
fn failure_and_async_findings_say_why_what_to_change_and_when_it_is_fine() {
    let found = findings_that_say_why(
        [
            workspace("prec_async", None),
            workspace("col_locations", None),
            workspace("swallow_log", None),
            workspace("erasure_map_err", None),
            workspace("task_detached", None),
            workspace("panic_reach_pos", None),
        ],
        &[
            "blocking-in-async",
            "bool-literal-argument",
            "detached-fallible-task",
            "error-source-erasure",
            "log-and-swallow",
            "panic-reachable-from-pub",
            "silent-error",
            "single-impl-trait",
            "stringly-error",
            "time-in-test",
            "unshared-pointer",
            "unwired-code",
            "unwrap-on-lookup",
        ],
    );
    let direct = found
        .iter()
        .find(|diagnostic| {
            diagnostic.lint == korsai::Lint::BlockingInAsync
                && diagnostic.key == "prec_async::boxed_direct"
        })
        .unwrap();
    assert_eq!(
        direct.fix,
        "in `prec_async::boxed_direct`, use the async versions (`std::fs::read_to_string` → `tokio::fs::read_to_string`) or move the blocking calls into `tokio::task::spawn_blocking`"
    );
}

#[test]
fn unfinished_and_unused_findings_say_why_what_to_change_and_when_it_is_fine() {
    let found = findings_that_say_why(
        [
            workspace("stub_fake", None),
            workspace("inert_config", None),
            workspace("ident_crate_allow", None),
            workspace("ux_mixed", None),
            workspace("pub_without_workspace_user_pos", None),
            workspace("test_only_api_pos", None),
        ],
        &[
            "bool-literal-argument",
            "fake-implementation",
            "inert-config-field",
            "module-cycle",
            "pub-without-workspace-user",
            "silent-error",
            "single-impl-trait",
            "test-only-api",
            "unwired-code",
        ],
    );
    assert_eq!(
        report(&found, "stub_fake::send_email").fix,
        "implement `stub_fake::send_email` so that it uses `to`, `subject` and `body`; until then, make the placeholder fail loudly with `todo!()` or an error"
    );
}

#[test]
fn redundant_code_findings_say_why_what_to_change_and_when_it_is_fine() {
    findings_that_say_why(
        [
            workspace("accessor_pub_pos", None),
            workspace("synonym_pos", None),
            workspace("synonym_fwd_pos", None),
            workspace("shim_reexport_pos", None),
            workspace("dependency_for_one_item_pos", None),
            workspace("dup_body_pos", None),
            workspace("forwarding_wrapper_pos", None),
            workspace("single_instantiation_pos", None),
            workspace("single_impl_bounds_pos", None),
            workspace("needless_clone", None),
            workspace("needless_owned_param", None),
            workspace("unshared_pointer", None),
        ],
        &[
            "accessor-beside-pub-field",
            "dependency-for-one-item",
            "duplicate-body",
            "forwarding-wrapper",
            "needless-clone",
            "needless-owned-param",
            "panic-reachable-from-pub",
            "pub-without-workspace-user",
            "shim-reexport",
            "silent-error",
            "single-impl-trait",
            "single-instantiation-generic",
            "synonym-function",
            "tuple-return-indexed",
            "unshared-pointer",
            "unwired-code",
        ],
    );
}

#[test]
fn impl_away_from_type() {
    check(&[
        case(
            "impl_away_pos",
            None,
            &[
                "impl-away-from-type fx::consumer::impl State",
                "impl-away-from-type fx::glue::<State as Step>",
            ],
        ),
        case("impl_away_neg", None, &[]),
        case(
            "impl_away_cycle",
            None,
            &["impl-away-from-type fx::screens::impl Screen"],
        ),
        case(
            "impl_away_evade",
            None,
            &["impl-away-from-type fx::consumer::deeper::impl State"],
        ),
    ]);
}

#[test]
fn impl_away_from_type_names_the_circle() {
    let found = diagnostics(workspace("impl_away_cycle", None));
    let fix = &report(&found, "fx::screens::impl Screen").fix;
    assert!(
        fix.contains("`fx::screen` -> `fx::screens` -> `fx::screen`")
            && fix.contains("wrong layering")
            && !fix.starts_with("move `impl Screen` into"),
        "{fix}"
    );
}

#[test]
fn forwarding_wrapper() {
    // A newtype over a workspace type that forwards its whole API is this rule's finding, not
    // also `pass-through-layer`'s. A check in a constructor, `TryFrom` in another crate, a
    // method that calls a free function or another method of `self`, or that combines the
    // field with a parameter, no forwarder or no construction seen keeps a newtype out; a
    // method that is one expression over the field does not.
    check(&[
        case(
            "forwarding_wrapper_pos",
            None,
            &[
                "forwarding-wrapper fx::ids::Ids",
                "forwarding-wrapper fx::ids::Name",
                "forwarding-wrapper fx::repo::Store",
            ],
        ),
        case("forwarding_wrapper_neg", None, &[]),
        case(
            "forwarding_wrapper_evade",
            None,
            &["forwarding-wrapper fx::Ids"],
        ),
    ]);
}

#[test]
fn accessor_beside_pub_field() {
    check(&[
        case(
            "accessor_pub_pos",
            None,
            &[
                "accessor-beside-pub-field fx::q::Q::bits",
                "accessor-beside-pub-field fx::q::Q::tag",
            ],
        ),
        case("accessor_pub_neg", None, &[]),
        case(
            "accessor_pub_evade",
            None,
            &[
                "accessor-beside-pub-field fx::q::Q::bits",
                "accessor-beside-pub-field fx::q::Q::items",
                "accessor-beside-pub-field fx::q::Q::name",
            ],
        ),
    ]);
}

#[test]
fn synonym_function_getters() {
    check(&[
        case(
            "synonym_pos",
            None,
            &[
                "synonym-function fx::q::Q::bits,direct_bits",
                "synonym-function fx::q::Q::label,name,title",
            ],
        ),
        case("synonym_neg", None, &[]),
        case(
            "synonym_evade",
            None,
            &[
                "synonym-function fx::q::Q::label,name",
                "synonym-function fx::q::Q::tag,tag_value",
            ],
        ),
    ]);
}

/// Proc-macro entry points go by their names, and functions whose body only panics are stubs:
/// neither is a synonym of another. Two plain functions that make one call still are.
#[test]
fn synonym_function_skips_entry_points_and_panic_stubs() {
    let found = reports(workspace("synonym_fwd_stubs", None), "synonym-function");
    let keys: Vec<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(keys, ["app::double::app::doubled,app::twice"]);
}

#[test]
fn synonym_function_forwarders() {
    check(&[
        case(
            "synonym_fwd_pos",
            None,
            &[
                "synonym-function alloc::vec::Vec::len::model::Q::count,model::Q::len",
                "synonym-function alloc::vec::Vec::len::model::R::count,model::R::len",
                "synonym-function alloc::vec::Vec::push::model::Q::add,model::Q::push",
                "synonym-function model::Q::bits::app::direct_bits,tool::raw_bits",
                "synonym-function model::Q::count::model::east::total,model::west::total",
                "synonym-function model::Q::label,name",
            ],
        ),
        case("synonym_fwd_neg", None, &[]),
        case(
            "synonym_fwd_evade",
            None,
            &[
                "synonym-function alloc::vec::Vec::push::fx::Q::push,fx::Q::push_copy",
                "synonym-function fx::Q::bits::fx::Q::cast_bits,fx::Q::cloned_bits,fx::Q::direct_bits,fx::Q::offset_bits",
            ],
        ),
    ]);
}

#[test]
fn stringly_matched_error() {
    check(&[
        case(
            "stringly_matched_pos",
            None,
            &[
                "stringly-matched-error fx::store::find",
                "stringly-matched-error fx::store::lookup",
                "stringly-matched-error fx::store::open",
                "stringly-matched-error fx::store::probe",
                "stringly-matched-error fx::store::resolve",
                "synonym-function fx::store::lookup::fx::store::find,fx::store::resolve",
            ],
        ),
        case("stringly_matched_neg", None, &[]),
        case(
            "stringly_matched_evade",
            None,
            &[
                "stringly-matched-error fx::store::fetch",
                "stringly-matched-error fx::store::lookup",
                "stringly-matched-error fx::store::open",
            ],
        ),
    ]);
}

#[test]
fn shim_reexport() {
    check(&[
        case(
            "shim_reexport_pos",
            None,
            &["shim-reexport facade::Compression"],
        ),
        case("shim_reexport_neg", None, &[]),
        case(
            "shim_reexport_evade",
            None,
            &[
                "dependency-for-one-item facade -> core_lib",
                "shim-reexport facade::Codec",
            ],
        ),
    ]);
}

/// A package that gathers the API of three or more workspace packages and defines next to
/// nothing itself (one item per ten re-exports at most) is a facade, and a `prelude` module
/// gathers names on purpose: neither is reported. Re-exports in other modules, of a package
/// that re-exports one package only, or beside code of its own are still reported.
#[test]
fn shim_reexport_skips_facades_and_preludes() {
    let found: BTreeSet<String> = reports(workspace("shim_reexport_gather", None), "shim-reexport")
        .into_iter()
        .map(|diagnostic| diagnostic.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from(
            [
                "mixed::compat::A2",
                "shim::A3",
                "shim::A4",
                "toolkit::A1",
                "toolkit::B1",
                "toolkit::G1",
            ]
            .map(str::to_owned)
        )
    );
}

#[test]
fn pub_without_workspace_user() {
    check(&[
        case(
            "pub_without_workspace_user_pos",
            None,
            &[
                "pub-without-workspace-user core_lib::Engine::advance",
                "pub-without-workspace-user core_lib::Sample",
                "pub-without-workspace-user core_lib::Samples",
                "pub-without-workspace-user core_lib::scale",
            ],
        ),
        case("pub_without_workspace_user_neg", None, &[]),
        case(
            "pub_without_workspace_user_evade",
            None,
            &["pub-without-workspace-user core_lib::inner::scale"],
        ),
        case(
            "pub_without_workspace_user_uniffi",
            None,
            &[
                "pub-without-workspace-user mobile::Core::internal",
                "pub-without-workspace-user mobile::helper",
            ],
        ),
    ]);
}

#[test]
fn test_only_api() {
    check(&[
        case(
            "test_only_api_pos",
            None,
            &[
                "test-only-api core_lib::engine::Engine::replace_state",
                "test-only-api core_lib::model::sample",
            ],
        ),
        case("test_only_api_neg", None, &[]),
        case(
            "test_only_api_evade",
            None,
            &["unwired-code core_lib::engine::Engine::replace_state"],
        ),
    ]);
}

#[test]
fn dependency_for_one_item() {
    check(&[
        case(
            "dependency_for_one_item_pos",
            None,
            &["dependency-for-one-item app -> util"],
        ),
        case("dependency_for_one_item_neg", None, &[]),
        case(
            "dependency_for_one_item_evade",
            None,
            &["dependency-for-one-item app -> util"],
        ),
    ]);
}

#[test]
fn single_impl_trait_self_scope() {
    check(&[
        case(
            "single_impl_trait_scope",
            None,
            &["single-impl-trait app::Summary"],
        ),
        case(
            "single_impl_trait_scope",
            Some("workspace"),
            &[
                "single-impl-trait app::Render",
                "single-impl-trait app::Summary",
            ],
        ),
    ]);
}

#[test]
fn single_impl_trait_bound_sites() {
    check(&[
        case(
            "single_impl_bounds_pos",
            None,
            &[
                "single-impl-trait fx::BodyView",
                "single-impl-trait fx::Lights",
                "single-impl-trait fx::Shape",
                "unwired-code fx::NoBodies",
            ],
        ),
        case("single_impl_bounds_neg", None, &["unwired-code fx::Replay"]),
        case(
            "single_impl_bounds_neg",
            Some("production-only"),
            &[
                "single-impl-trait fx::Clock",
                "single-impl-trait fx::Engine",
                "unwired-code fx::Replay",
            ],
        ),
        case(
            "single_impl_bounds_evade",
            None,
            &[
                "single-impl-trait fx::Cache",
                "single-impl-trait fx::Sink",
                "single-impl-trait fx::Store",
            ],
        ),
    ]);
}

#[test]
fn bool_literal_argument() {
    check(&[
        case(
            "bool_arg_pos",
            None,
            &[
                "bool-literal-argument fx::scene::Scene::draw(wireframe)",
                "bool-literal-argument fx::scene::blur(soft)",
                "bool-literal-argument fx::scene::render(fast)",
            ],
        ),
        case("bool_arg_neg", None, &[]),
        case(
            "bool_arg_evade",
            None,
            &[
                "bool-literal-argument fx_core::draw::Brush::stroke(soft)",
                "bool-literal-argument fx_core::draw::outline(thick)",
                "bool-literal-argument fx_core::draw::render(fast)",
                "bool-literal-argument fx_core::draw::shade(dark)",
            ],
        ),
    ]);
}

/// Functions that read alike and call other items, use other types or belong to another state.
#[test]
fn duplicate_body_knows_what_the_names_stand_for() {
    let found = reports(workspace("duplicate_body_resolved", None), "duplicate-body");
    assert_eq!(
        keys_of(&found),
        BTreeSet::from([
            "app::head,base::head",
            "app::same::aim,app::same::point",
            "app::same::fetch,app::same::load",
            "app::same::reach,app::same::span",
            "app::same::sum,app::same::total",
        ])
    );
}

/// The options of a `{}` are no value that a function could take.
#[test]
fn repeated_logic_shows_format_options_as_written() {
    let found = reports(workspace("duplicate_body_resolved", None), "repeated-logic");
    let found = report(&found, "app::build::pad,app::build::round");
    assert!(
        found
            .fix
            .contains("with a `String` for `format!(x, \"{:4}\")` / `format!(x, \"{:.4}\")`"),
        "{}",
        found.fix
    );
}

#[test]
fn duplicate_body() {
    check(&[
        case(
            "dup_body_pos",
            None,
            &[
                "duplicate-body app::lerp,math::lerp",
                "duplicate-body app::wrap,tool::wrap",
            ],
        ),
        case("dup_body_neg", None, &[]),
        case(
            "dup_body_evade",
            None,
            &[
                "duplicate-body app::renamed,math::smoothstep",
                "repeated-logic app::retuned,math::smoothstep",
                "repeated-logic math::smoothstep<-app::swapped",
            ],
        ),
    ]);
}

#[test]
fn tuple_return_indexed() {
    check(&[
        case(
            "tuple_index_pos",
            None,
            &[
                "panic-reachable-from-pub fx::span::split",
                "tuple-return-indexed fx::span::Text::bounds",
                "tuple-return-indexed fx::span::split",
            ],
        ),
        case(
            "tuple_index_wrapped",
            None,
            &[
                "tuple-return-indexed fx::span::bound",
                "tuple-return-indexed fx::span::fetch",
                "tuple-return-indexed fx::span::find",
                "tuple-return-indexed fx::span::later",
                "tuple-return-indexed fx::span::load",
                "tuple-return-indexed fx::span::open",
                "tuple-return-indexed fx::span::parse",
            ],
        ),
        case(
            "tuple_index_neg",
            None,
            &[
                "panic-reachable-from-pub fx::span::measure",
                "panic-reachable-from-pub fx::span::split",
            ],
        ),
        case(
            "tuple_index_evade",
            None,
            &[
                "tuple-return-indexed fx_core::grid::Grid::size",
                "tuple-return-indexed fx_core::grid::origin",
            ],
        ),
    ]);
}

#[test]
fn panic_in_macro_names_a_handwritten_caller_as_root() {
    let found = diagnostics(workspace("panic_reach_macro_root", None));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].key, "dep::must!");
    assert!(
        found[0].message.contains("into 2 functions")
            && found[0].message.contains("the public `app::plain`"),
        "{}",
        found[0].message
    );
}

/// What `panic_reach_evade` reports: each case that nearly matches a safe pattern.
const PANIC_REACH_EVADE: &[&str] = &[
    "duplicate-body app::at_length,app::inclusive_guard",
    "panic-reachable-from-pub app::Sorted::cleared",
    "panic-reachable-from-pub app::Sorted::err_removed",
    "panic-reachable-from-pub app::Sorted::helper_other_field",
    "panic-reachable-from-pub app::Sorted::helper_two_levels",
    "panic-reachable-from-pub app::Sorted::helper_with_offset",
    "panic-reachable-from-pub app::Sorted::other_vec",
    "panic-reachable-from-pub app::Sorted::repeated",
    "panic-reachable-from-pub app::Sorted::shifted",
    "panic-reachable-from-pub app::Sorted::trait_slot",
    "panic-reachable-from-pub app::Sorted::tuple_other_position",
    "panic-reachable-from-pub app::address_past",
    "panic-reachable-from-pub app::after_letter",
    "panic-reachable-from-pub app::at_length",
    "panic-reachable-from-pub app::backwards",
    "panic-reachable-from-pub app::before_unchecked",
    "panic-reachable-from-pub app::beyond_panels",
    "panic-reachable-from-pub app::capped_by_other",
    "panic-reachable-from-pub app::changed_first",
    "panic-reachable-from-pub app::checked_other",
    "panic-reachable-from-pub app::chunk_short",
    "panic-reachable-from-pub app::clamped_seconds",
    "panic-reachable-from-pub app::cleared_after_check",
    "panic-reachable-from-pub app::cleared_after_guard",
    "panic-reachable-from-pub app::cleared_first",
    "panic-reachable-from-pub app::cleared_in_closure",
    "panic-reachable-from-pub app::counted_chain",
    "panic-reachable-from-pub app::counted_other",
    "panic-reachable-from-pub app::counted_then_cleared",
    "panic-reachable-from-pub app::either_guard",
    "panic-reachable-from-pub app::either_tail",
    "panic-reachable-from-pub app::enumerate_longer",
    "panic-reachable-from-pub app::filter_below",
    "panic-reachable-from-pub app::filter_either",
    "panic-reachable-from-pub app::filter_or_default",
    "panic-reachable-from-pub app::filter_other_value",
    "panic-reachable-from-pub app::filter_then_mutated",
    "panic-reachable-from-pub app::grown_between",
    "panic-reachable-from-pub app::halves",
    "panic-reachable-from-pub app::hash_past",
    "panic-reachable-from-pub app::header_past_end",
    "panic-reachable-from-pub app::header_shifted",
    "panic-reachable-from-pub app::header_unbounded",
    "panic-reachable-from-pub app::in_vendored_args",
    "panic-reachable-from-pub app::inclusive_guard",
    "panic-reachable-from-pub app::insert_second",
    "panic-reachable-from-pub app::json_any",
    "panic-reachable-from-pub app::json_map",
    "panic-reachable-from-pub app::json_position",
    "panic-reachable-from-pub app::json_reassigned",
    "panic-reachable-from-pub app::last_unchecked",
    "panic-reachable-from-pub app::lenient",
    "panic-reachable-from-pub app::locked",
    "panic-reachable-from-pub app::longer_source",
    "panic-reachable-from-pub app::loop_past",
    "panic-reachable-from-pub app::map_or_other_default",
    "panic-reachable-from-pub app::map_or_scaled",
    "panic-reachable-from-pub app::map_or_two_past",
    "panic-reachable-from-pub app::moved_index",
    "panic-reachable-from-pub app::narrowed_chunks",
    "panic-reachable-from-pub app::nibble",
    "panic-reachable-from-pub app::other_enumerate",
    "panic-reachable-from-pub app::other_guard",
    "panic-reachable-from-pub app::other_option",
    "panic-reachable-from-pub app::other_prefix",
    "panic-reachable-from-pub app::other_start",
    "panic-reachable-from-pub app::other_tail",
    "panic-reachable-from-pub app::other_text",
    "panic-reachable-from-pub app::parse_one",
    "panic-reachable-from-pub app::past_end",
    "panic-reachable-from-pub app::past_pattern",
    "panic-reachable-from-pub app::picky",
    "panic-reachable-from-pub app::popped",
    "panic-reachable-from-pub app::popped_in_loop",
    "panic-reachable-from-pub app::put_defaulted",
    "panic-reachable-from-pub app::put_inclusive",
    "panic-reachable-from-pub app::put_wider",
    "panic-reachable-from-pub app::raised_by_zero",
    "panic-reachable-from-pub app::raised_to_length",
    "panic-reachable-from-pub app::read_locked",
    "panic-reachable-from-pub app::ready_after_pop",
    "panic-reachable-from-pub app::replaced_after_trim",
    "panic-reachable-from-pub app::reset",
    "panic-reachable-from-pub app::reversed_cut",
    "panic-reachable-from-pub app::rows_at_least_negative",
    "panic-reachable-from-pub app::rows_at_least_zero",
    "panic-reachable-from-pub app::rows_capped",
    "panic-reachable-from-pub app::rows_mutable",
    "panic-reachable-from-pub app::rows_narrowed",
    "panic-reachable-from-pub app::rows_shifted",
    "panic-reachable-from-pub app::second",
    "panic-reachable-from-pub app::shared",
    "panic-reachable-from-pub app::shared_mut",
    "panic-reachable-from-pub app::short_copy",
    "panic-reachable-from-pub app::shrinking",
    "panic-reachable-from-pub app::signed_rate",
    "panic-reachable-from-pub app::sized_elsewhere",
    "panic-reachable-from-pub app::text_tail",
    "panic-reachable-from-pub app::through_inclusive",
    "panic-reachable-from-pub app::too_far",
    "panic-reachable-from-pub app::trimmed_other",
    "panic-reachable-from-pub app::trimmed_start",
    "panic-reachable-from-pub app::tuple_cast_other",
    "panic-reachable-from-pub app::tuple_middle",
    "panic-reachable-from-pub app::tuple_mutable_width",
    "panic-reachable-from-pub app::tuple_rest",
    "panic-reachable-from-pub app::unordered_drain",
    "panic-reachable-from-pub app::unwrap_in_must_args",
    "panic-reachable-from-pub app::wide",
    "panic-reachable-from-pub app::wide_byte",
    "panic-reachable-from-pub app::wide_prefix",
    "unwrap-on-lookup app::widest_unchecked",
    "panic-reachable-from-pub app::window_past",
    "panic-reachable-from-pub dep::must!",
    "repeated-logic app::cleared_after_check<-app::reset",
    "untyped-json app::json_chain",
];

#[test]
fn panic_reachable_from_pub() {
    check(&[
        case(
            "panic_reach_pos",
            None,
            &[
                "panic-reachable-from-pub app::<Grid as Index<usize>>::index",
                "panic-reachable-from-pub app::<Rows as Index<RangeFull>>::index",
                "unwrap-on-lookup app::<Wire as Codec>::decode",
                "panic-reachable-from-pub app::bounded",
                "panic-reachable-from-pub app::digits",
                "panic-reachable-from-pub app::fail",
                "panic-reachable-from-pub dep::first",
            ],
        ),
        case(
            "panic_reach_neg",
            None,
            &["duplicate-body fx::last_checked,fx::last_of"],
        ),
        case(
            "panic_reach_never_runs",
            None,
            &[
                "panic-reachable-from-pub app::else_branch",
                "panic-reachable-from-pub app::negated",
                "panic-reachable-from-pub app::platform",
                "panic-reachable-from-pub app::runtime",
                "panic-reachable-from-pub app::shared",
            ],
        ),
        case("panic_reach_evade", None, PANIC_REACH_EVADE),
    ]);
}

#[test]
fn panic_reachable_from_pub_points_a_poisoned_lock_at_the_panics_under_it() {
    let found = reports(
        workspace("panic_reach_evade", None),
        "panic-reachable-from-pub",
    );
    let locked = report(&found, "app::locked");
    assert!(
        locked.fix.contains("another holder panicked"),
        "{}",
        locked.fix
    );
    assert!(
        !locked.fix.contains("parking_lot") && !locked.fix.contains("into_inner"),
        "{}",
        locked.fix
    );
    assert!(
        locked.legit_if.contains("panics on purpose"),
        "{}",
        locked.legit_if
    );
    let said = format!("{} {:?}", locked.message, locked.evidence);
    assert!(
        said.contains("earlier holder of the lock panicked"),
        "{said}"
    );
    let other = report(&found, "app::shared");
    assert!(!other.fix.contains("parking_lot"), "{}", other.fix);
}

const LOCK_UNDECIDED: [(&str, &str); 28] = [
    ("app::Deferred::run", "a closure"),
    ("app::Latent::run", "`late` runs a closure"),
    (
        "app::Macroed::run",
        "a call of `std::option::Option::<T>::unwrap` from outside the workspace",
    ),
    (
        "app::opaque_panics",
        "the lock is held through a pointer such as an `Arc`",
    ),
    ("app::Binding::peek", "the lock is bound by a pattern"),
    ("app::Awaiting::wait", "an `.await`"),
    ("app::Boxed::get", "the lock is a field of a generic type"),
    ("app::Closing::next", "a closure"),
    (
        "app::Dropping::clear",
        "an assignment that drops the old value",
    ),
    (
        "app::Dynamic::apply",
        "a call through a closure, a function pointer or `dyn`",
    ),
    (
        "app::Lent::get",
        "the lock is used other than by taking its guard",
    ),
    ("app::Looping::spin", "a `for` loop"),
    ("app::Open::get", "the field is `pub`"),
    ("app::Operating::double", "an overloaded operator"),
    (
        "app::Outside::pause",
        "a call of `std::thread::yield_now` from outside the workspace",
    ),
    ("app::Questioning::take", "the `?` operator"),
    (
        "app::Returning::guard",
        "the guard is moved, returned or stored",
    ),
    ("app::Storing::keep", "the guard is moved or stored"),
    (
        "app::Waiting::wait_ready",
        "a condition variable waits or notifies",
    ),
    (
        "app::Waiting::open",
        "a condition variable waits or notifies",
    ),
    (
        "app::by_arc",
        "the lock is held through a pointer such as an `Arc`",
    ),
    ("app::by_reference", "the lock is behind a reference"),
    ("app::either", "the lock is behind a reference"),
    ("app::passes_on", "the lock is behind a reference"),
    ("app::by_name", "the lock is behind a reference"),
    ("app::from_outside", "the lock is behind a reference"),
    (
        "app::Passed::left",
        "the lock is used other than by taking its guard",
    ),
    (
        "app::Passed::public",
        "the lock is used other than by taking its guard",
    ),
];

#[test]
fn poisoned_lock_fix_follows_the_code_under_the_guard() {
    let found = reports(workspace("lock_rows", None), "panic-reachable-from-pub");
    let fix = |key: &str| report(&found, key).fix.clone();
    let atomic = "this lock is not necessary: every holder only reads and writes `credits`, `closed`; pack them into one atomic word and change it with `fetch_update`";
    let undecided = "korsai cannot see all code under this lock: ";

    for key in [
        "app::Credits::grant",
        "app::Credits::acquire",
        "app::Credits::is_closed",
        "app::Helped::bump",
    ] {
        assert!(fix(key).starts_with(atomic), "{key}: {}", fix(key));
    }
    // Nothing under these locks can panic, and no atomic can replace them.
    for silent in ["Anchors", "Wires", "Silent"] {
        let prefix = format!("app::{silent}::");
        assert!(
            !found.iter().any(|d| d.key.starts_with(&prefix)),
            "{found:?}"
        );
    }
    assert!(!found.iter().any(|d| d.key == "app::copied"), "{found:?}");
    for key in [
        "app::Tallies::hit",
        "app::Tallies::names",
        "app::Tallies::hit_by_call",
    ] {
        assert!(
            fix(key).starts_with(
                "only arithmetic that overflows can panic under this lock (`app/src/lib.rs:"
            ),
            "{key}: {}",
            fix(key)
        );
    }
    // The lock of a parameter is the field that all callers pass.
    assert!(
        fix("app::read_counter").starts_with("this lock is not necessary: "),
        "{}",
        fix("app::read_counter")
    );
    for key in ["app::Passed::check", "app::Passed::checked"] {
        assert!(
            fix(key).contains("`app::Passed::check` has a panic the compiler does not rule out while it holds this lock"),
            "{key}: {}",
            fix(key)
        );
    }
    for key in ["app::Ledger::put", "app::Ledger::peek"] {
        let text = fix(key);
        assert!(
            text.contains(
                "`app::Ledger::put` has a panic the compiler does not rule out while it holds this lock (`app/src/lib.rs:"
            ),
            "{key}: {text}"
        );
    }
    assert!(
        fix("app::Via::set").contains(
            "in `app::limited`, which it calls); make the critical section unable to panic"
        ),
        "{}",
        fix("app::Via::set")
    );
    assert!(
        fix("app::Early::early").contains(atomic),
        "{}",
        fix("app::Early::early")
    );

    for (key, reason) in LOCK_UNDECIDED {
        let text = fix(key);
        assert!(
            text.contains(&format!("{undecided}{reason}")),
            "{key}: {text}"
        );
        assert!(
            !text.contains("does not rule out while it holds"),
            "{key}: {text}"
        );
    }

    let designs = ["Credits::grant", "Ledger::put", "Tallies::hit"];
    for key in designs {
        let text = fix(&format!("app::{key}"));
        for word in [
            "parking_lot",
            "tokio",
            "crossbeam",
            "Mutex",
            "RwLock",
            "Semaphore",
        ] {
            assert!(!text.contains(word), "{key} names {word}: {text}");
        }
    }
    let evidence = &report(&found, "app::Credits::grant").evidence;
    assert!(
        evidence
            .iter()
            .any(|line| line.starts_with("lock analysis: lock `")
                && line.contains("3 critical sections")),
        "{evidence:?}"
    );
}

#[test]
fn single_instantiation_generic() {
    check(&[
        case(
            "single_instantiation_pos",
            None,
            &[
                "single-instantiation-generic fx::Holder<T>",
                "single-instantiation-generic fx::ListShape<N>",
                "single-instantiation-generic fx::relay<V>",
                "single-instantiation-generic fx::wrap<T>",
            ],
        ),
        case("single_instantiation_neg", None, &[]),
        case(
            "single_instantiation_evade",
            None,
            &[
                "single-instantiation-generic fx::Cache<K>",
                "single-instantiation-generic fx::Slot<T>",
                "single-instantiation-generic fx::Store<T>",
                "single-instantiation-generic fx::keep<T>",
            ],
        ),
    ]);
}

#[test]
fn single_instantiation_generic_names_the_types_of_tests() {
    let found = diagnostics(workspace("single_instantiation_tests", None));
    assert!(
        found
            .iter()
            .all(|diagnostic| diagnostic.key != "fx::total<T>"),
        "a type that the tests give the parameter beside production's is a second type"
    );
    let load = found
        .iter()
        .find(|diagnostic| diagnostic.key == "fx::load<R>")
        .expect("the parameter of `load` is reported");
    assert!(
        load.evidence
            .contains(&"tests also use: `tests::Fake` at src/main.rs:45".to_owned()),
        "{:?}",
        load.evidence
    );
    assert!(load.fix.contains("fixture built from it"), "{}", load.fix);
    assert!(load.legit_if.contains("empty host"), "{}", load.legit_if);
}

const SILENT_ERROR_VENDOR_STUBS: &[(&str, &str, &str)] = &[
    (
        "vendor/chrono",
        "chrono",
        "pub struct OutOfRangeError;
pub struct TimeDelta;
impl TimeDelta {
    pub fn to_std(&self) -> Result<std::time::Duration, OutOfRangeError> {
        Err(OutOfRangeError)
    }
}
",
    ),
    (
        "vendor/rustls",
        "rustls",
        "pub mod crypto {
    pub struct CryptoProvider;
    impl CryptoProvider {
        pub fn install_default(self) -> Result<(), std::sync::Arc<Self>> {
            Ok(())
        }
    }
}
",
    ),
    (
        "vendor/tracing_subscriber",
        "tracing_subscriber",
        "pub mod filter {
    pub struct FromEnvError;
    pub struct EnvFilter;
    impl EnvFilter {
        pub fn try_from_default_env() -> Result<Self, FromEnvError> {
            Err(FromEnvError)
        }
        pub fn new(_s: &str) -> Self {
            Self
        }
    }
}
",
    ),
    (
        "vendor/log",
        "log",
        "#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }};
}
",
    ),
];

const SILENT_ERROR_APP_SRC: &str = r#"use std::time::Duration;

fn fallible() -> Result<u32, &'static str> {
    Ok(1)
}

async fn slow_work() -> Result<(), &'static str> {
    Ok(())
}

tokio::task_local! {
    static REQ_ID: u32;
}

// ---- not reported ----

pub fn chrono_clamp(d: chrono::TimeDelta) -> Duration {
    d.to_std().unwrap_or_default()
}

pub fn install_tls() {
    let _ = rustls::crypto::CryptoProvider.install_default();
}

pub fn init_filter() -> tracing_subscriber::filter::EnvFilter {
    tracing_subscriber::filter::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::filter::EnvFilter::new("info"))
}

pub fn task_local_outside_scope() -> u32 {
    REQ_ID.try_with(|id| *id).unwrap_or(0)
}

pub fn tokio_once_cell(cell: &tokio::sync::OnceCell<String>) {
    let _ = cell.set("first".to_owned());
}

pub async fn abort_then_drain(handle: tokio::task::JoinHandle<()>) {
    handle.abort();
    let _ = handle.await;
}

pub async fn wait_at_most(notify: &tokio::sync::Notify) {
    let _ = tokio::time::timeout(Duration::from_millis(10), notify.notified()).await;
}

pub fn logged_fallback() {
    log::info!("value={}", fallible().unwrap_or_default());
}

// ---- still reported ----

pub async fn join_without_abort(handle: tokio::task::JoinHandle<()>) {
    let _ = handle.await;
}

pub async fn conditional_abort_join(handle: tokio::task::JoinHandle<()>, cancel: bool) {
    if cancel {
        handle.abort();
    }
    let _ = handle.await;
}

pub async fn timeout_on_real_work() {
    let _ = tokio::time::timeout(Duration::from_millis(10), slow_work()).await;
}

pub async fn dropped_oneshot_recv(rx: tokio::sync::oneshot::Receiver<u32>) -> u32 {
    rx.await.unwrap_or_default()
}
"#;

#[test]
fn silent_error_idioms_log_macros_and_dev_only_crates() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\", \"test_support\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    for &(dir, name, lib) in SILENT_ERROR_VENDOR_STUBS {
        let pkg = root.join(dir);
        fs::create_dir_all(pkg.join("src")).unwrap();
        fs::write(
            pkg.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        )
        .unwrap();
        fs::write(pkg.join("src/lib.rs"), lib).unwrap();
    }

    let support = root.join("test_support");
    fs::create_dir_all(support.join("src")).unwrap();
    fs::write(
        support.join("Cargo.toml"),
        "[package]\nname = \"test_support\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        support.join("src/lib.rs"),
        "pub fn cleanup(path: &str) { let _ = std::fs::remove_file(path); }\n",
    )
    .unwrap();

    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("Cargo.toml"),
        r#"[package]
name = "app"
version = "0.1.0"
edition = "2024"

[dependencies]
tokio = { version = "1", features = ["rt", "sync", "time"] }
chrono = { path = "../vendor/chrono" }
rustls = { path = "../vendor/rustls" }
tracing_subscriber = { path = "../vendor/tracing_subscriber" }
log = { path = "../vendor/log" }

[dev-dependencies]
test_support = { path = "../test_support" }
"#,
    )
    .unwrap();
    fs::write(app.join("src/lib.rs"), SILENT_ERROR_APP_SRC).unwrap();

    let found: BTreeSet<String> = reports(root, "silent-error")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "app::conditional_abort_join".to_owned(),
            "app::dropped_oneshot_recv".to_owned(),
            "app::join_without_abort".to_owned(),
            "app::timeout_on_real_work".to_owned(),
        ])
    );
}

const TIME_IN_TEST_LIB_SRC: &str = r#"pub mod clock {
    pub fn now() -> std::time::Instant {
        std::time::Instant::now()
    }
}

pub fn check_ttl() -> std::time::Instant {
    clock::now()
}

pub fn bind_real_socket() {
    let _ = std::net::TcpListener::bind("127.0.0.1:0");
}

pub fn pure_socket_addr() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([127, 0, 0, 1], 8080))
}

pub fn live(var: &str) -> bool {
    std::env::var(var).is_ok()
}

pub fn live_url() -> Option<String> {
    std::env::var("LIVE_URL").ok()
}

pub fn always_false() -> bool {
    false
}
"#;

const TIME_IN_TEST_SUITE_SRC: &str = r#"use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static READY: AtomicBool = AtomicBool::new(true);

fn ready() -> bool {
    READY.load(Ordering::Relaxed)
}

// ---- not reported ----

async fn inner_paused_helper() {
    tokio::time::sleep(Duration::from_secs(5)).await;
}

async fn outer_paused_helper() {
    inner_paused_helper().await;
}

#[tokio::test(start_paused = true)]
async fn calls_paused_helper() {
    outer_paused_helper().await;
}

async fn ignored_only_helper() {
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[test]
#[ignore]
fn ignored_sync_test() {
    std::thread::sleep(Duration::from_millis(10));
}

#[tokio::test]
#[ignore = "live service"]
async fn ignored_async_test() {
    ignored_only_helper().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn env_gated_let_else() {
    let Ok(_) = std::env::var("LIVE") else {
        return;
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[test]
fn env_gated_if_return() {
    if std::env::var("LIVE").is_err() {
        return;
    }
    std::thread::sleep(Duration::from_millis(10));
}

#[tokio::test]
async fn env_gated_via_bool_helper() {
    if !prec_clock::live("LIVE") {
        return;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn env_gated_via_option_helper() {
    let Some(_url) = prec_clock::live_url() else {
        return;
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn bounded_poll_loop_assert() {
    let start = Instant::now();
    loop {
        if ready() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn bounded_poll_while_assert() {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn bounded_poll_while_conjunct() {
    let start = Instant::now();
    while !ready() && start.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn bounded_poll_timeout() {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if ready() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bounded_poll_for_range() {
    for _ in 0..50 {
        if ready() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn bounded_poll_timeout_continue() {
    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ready = ready();
            if !ready {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            return ready;
        }
    })
    .await
    .unwrap();
    assert!(answer);
}

#[tokio::test]
async fn bounded_poll_for_range_continue() {
    for _ in 0..50 {
        let Some(answer) = ready().then_some(7) else {
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        };
        assert_eq!(answer, 7);
        return;
    }
    panic!("not ready");
}

// ---- still reported ----

#[tokio::test]
async fn unbounded_poll_continue() {
    loop {
        if !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        }
        break;
    }
}

#[tokio::test]
async fn counted_continue_loop() {
    let mut tries = 0;
    loop {
        tries += 1;
        if tries < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        }
        break;
    }
}

async fn mixed_caller_helper() {
    tokio::time::sleep(Duration::from_secs(5)).await;
}

#[tokio::test(start_paused = true)]
async fn paused_caller() {
    mixed_caller_helper().await;
}

#[tokio::test]
async fn unpaused_caller() {
    mixed_caller_helper().await;
}

fn thread_sleep_in_paused_helper() {
    std::thread::sleep(Duration::from_millis(10));
}

#[tokio::test(start_paused = true)]
async fn calls_thread_sleep_helper() {
    thread_sleep_in_paused_helper();
}

#[test]
fn env_read_without_return() {
    let _ = std::env::var("CARGO_MANIFEST_DIR");
    std::thread::sleep(Duration::from_millis(10));
}

#[test]
fn env_panics_not_skipped() {
    let Ok(_) = std::env::var("LIVE") else {
        panic!("required");
    };
    std::thread::sleep(Duration::from_millis(10));
}

#[tokio::test]
async fn unbounded_poll_loop() {
    loop {
        if ready() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn unconditional_break_loop() {
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        break;
    }
}

#[tokio::test]
async fn fixed_delay_for_loop() {
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn pure_time_while_loop() {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(50) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn bare_sleep_with_real_io() {
    prec_clock::bind_real_socket();
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn bare_sleep_with_wall_clock_under_test() {
    let _ = prec_clock::check_ttl();
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn bare_sleep_with_pure_socket_addr() {
    let _ = prec_clock::pure_socket_addr();
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn non_env_helper_not_skipped() {
    if prec_clock::always_false() {
        return;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn env_helper_without_return() {
    let _ = prec_clock::live("LIVE");
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn elapsed_assert_with_real_io() {
    let start = Instant::now();
    prec_clock::bind_real_socket();
    assert!(start.elapsed() < Duration::from_millis(100));
}
"#;

#[test]
fn time_in_test_polls_skipped_paused_helpers_and_context() {
    let root = workspace("prec_clock", None);
    fs::write(root.join("src/lib.rs"), TIME_IN_TEST_LIB_SRC).unwrap();
    fs::write(root.join("tests/timing.rs"), TIME_IN_TEST_SUITE_SRC).unwrap();

    let found = reports(root, "time-in-test");
    let reported_keys: BTreeSet<String> = found.iter().map(|d| d.key.clone()).collect();
    assert_eq!(
        reported_keys,
        BTreeSet::from([
            "prec_clock::bare_sleep_with_pure_socket_addr".to_owned(),
            "prec_clock::bare_sleep_with_real_io".to_owned(),
            "prec_clock::bare_sleep_with_wall_clock_under_test".to_owned(),
            "prec_clock::counted_continue_loop".to_owned(),
            "prec_clock::elapsed_assert_with_real_io".to_owned(),
            "prec_clock::env_helper_without_return".to_owned(),
            "prec_clock::env_panics_not_skipped".to_owned(),
            "prec_clock::env_read_without_return".to_owned(),
            "prec_clock::fixed_delay_for_loop".to_owned(),
            "prec_clock::mixed_caller_helper".to_owned(),
            "prec_clock::non_env_helper_not_skipped".to_owned(),
            "prec_clock::pure_time_while_loop".to_owned(),
            "prec_clock::thread_sleep_in_paused_helper".to_owned(),
            "prec_clock::unbounded_poll_continue".to_owned(),
            "prec_clock::unbounded_poll_loop".to_owned(),
            "prec_clock::unconditional_break_loop".to_owned(),
        ])
    );

    let real_io = found
        .iter()
        .find(|d| d.key == "prec_clock::bare_sleep_with_real_io")
        .unwrap();
    assert!(
        real_io
            .evidence
            .iter()
            .any(|e| e.contains("reaches real I/O") && e.contains("std::net::TcpListener::bind")),
        "{:?}",
        real_io.evidence
    );
    assert!(!real_io.fix.contains("start_paused"), "{}", real_io.fix);
    assert!(real_io.fix.contains("bounded loop"), "{}", real_io.fix);

    let wall_clock = found
        .iter()
        .find(|d| d.key == "prec_clock::bare_sleep_with_wall_clock_under_test")
        .unwrap();
    assert!(
        wall_clock.evidence.iter().any(|e| {
            e.contains("std::time::Instant::now")
                && e.contains("paused Tokio clock does not advance")
        }),
        "{:?}",
        wall_clock.evidence
    );
    assert!(
        wall_clock.fix.contains("injectable clock"),
        "{}",
        wall_clock.fix
    );

    let pure_addr = found
        .iter()
        .find(|d| d.key == "prec_clock::bare_sleep_with_pure_socket_addr")
        .unwrap();
    assert!(
        pure_addr.fix.contains("start_paused = true"),
        "{}",
        pure_addr.fix
    );
    assert!(
        pure_addr
            .evidence
            .iter()
            .all(|e| !e.contains("reaches real I/O")),
        "{:?}",
        pure_addr.evidence
    );

    let elapsed_io = found
        .iter()
        .find(|d| d.key == "prec_clock::elapsed_assert_with_real_io")
        .unwrap();
    assert!(
        elapsed_io
            .evidence
            .iter()
            .any(|e| e.contains("reaches real I/O") && e.contains("elapsed()")),
        "{:?}",
        elapsed_io.evidence
    );
    assert!(
        elapsed_io.fix.contains("tokio::time::timeout"),
        "{}",
        elapsed_io.fix
    );
}

const DEV_ONLY_CORE_SRC: &str = r#"pub mod state {
    pub struct Holder {
        secret: u32,
        #[cfg(any(test, feature = "test-hooks"))]
        pub hook_flag: bool,
        pub leaked: Vec<u32>,
    }

    impl Holder {
        pub fn new() -> Self {
            Self {
                secret: 1,
                #[cfg(any(test, feature = "test-hooks"))]
                hook_flag: false,
                leaked: Vec::new(),
            }
        }

        pub fn bump(&mut self) -> u32 {
            self.secret += 1;
            self.secret
        }
    }
}

#[cfg(any(test, feature = "test-hooks"))]
pub mod hooks {
    use crate::state::Holder;

    pub async fn hook_only(h: &mut Holder, flag: bool) {
        h.hook_flag = flag;
        std::thread::sleep(std::time::Duration::from_millis(1));
        let _ = std::fs::read_to_string("missing");
        panic!("hook panic");
    }
}

pub async fn prod_with_stmt_hook(v: &[u8]) -> usize {
    #[cfg(any(test, feature = "test-hooks"))]
    if v.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(1));
        let _ = std::fs::read_to_string("missing");
        panic!("injected fault");
    }
    v.len()
}

pub async fn prod_real_issues(h: &mut state::Holder, v: &[u8]) -> u8 {
    h.leaked.push(1);
    std::thread::sleep(std::time::Duration::from_millis(1));
    let _ = std::fs::read_to_string("missing");
    v[0]
}
"#;

const DEV_ONLY_APP_SRC: &str = "pub async fn run(v: &[u8]) -> (usize, u8) {
    let mut h = core_lib::state::Holder::new();
    let _ = h.bump();
    (
        core_lib::prod_with_stmt_hook(v).await,
        core_lib::prod_real_issues(&mut h, v).await,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn uses_kit() {
        let _ = test_kit::pair();
    }
}
";

#[test]
fn dev_only_features_build_only_crates_and_stmt_cfg_gating() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"core_lib\", \"test_kit\", \"spec_gen\", \"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();

    let core_lib = root.join("core_lib");
    fs::create_dir_all(core_lib.join("src")).unwrap();
    fs::write(
        core_lib.join("Cargo.toml"),
        "[package]\nname = \"core_lib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\ntest-hooks = []\n",
    )
    .unwrap();
    fs::write(core_lib.join("src/lib.rs"), DEV_ONLY_CORE_SRC).unwrap();

    let test_kit = root.join("test_kit");
    fs::create_dir_all(test_kit.join("src")).unwrap();
    fs::write(
        test_kit.join("Cargo.toml"),
        "[package]\nname = \"test_kit\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncore_lib = { path = \"../core_lib\", features = [\"test-hooks\"] }\n",
    )
    .unwrap();
    fs::write(
        test_kit.join("src/lib.rs"),
        r#"pub fn pair() -> (u32, u32) { (1, 2) }
pub async fn kit_helper() -> u32 {
    std::thread::sleep(std::time::Duration::from_millis(1));
    let _ = std::fs::read_to_string("missing");
    pair().0
}
"#,
    )
    .unwrap();

    let spec_gen = root.join("spec_gen");
    fs::create_dir_all(spec_gen.join("src")).unwrap();
    fs::write(
        spec_gen.join("Cargo.toml"),
        "[package]\nname = \"spec_gen\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
    )
    .unwrap();
    fs::write(
        spec_gen.join("src/lib.rs"),
        "pub fn generate(raw: &str) -> String { assert!(!raw.is_empty(), \"empty spec\"); raw.to_owned() }\n",
    )
    .unwrap();

    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncore_lib = { path = \"../core_lib\" }\n\n[build-dependencies]\nspec_gen = { path = \"../spec_gen\" }\n\n[dev-dependencies]\ntest_kit = { path = \"../test_kit\" }\n",
    )
    .unwrap();
    fs::write(
        app.join("build.rs"),
        "fn main() { let _ = spec_gen::generate(\"ok\"); }\n",
    )
    .unwrap();
    fs::write(app.join("src/lib.rs"), DEV_ONLY_APP_SRC).unwrap();

    let keys = |rule: &str| -> BTreeSet<String> {
        reports(root.clone(), rule)
            .into_iter()
            .map(|d| d.key)
            .collect()
    };
    assert_eq!(
        keys("panic-reachable-from-pub"),
        BTreeSet::from(["core_lib::prod_real_issues".to_owned()])
    );
    assert_eq!(
        keys("blocking-in-async"),
        BTreeSet::from(["core_lib::prod_real_issues".to_owned()])
    );
    assert_eq!(
        keys("silent-error"),
        BTreeSet::from(["core_lib::prod_real_issues".to_owned()])
    );
    assert_eq!(
        keys("field-leak"),
        BTreeSet::from(["core_lib::state::Holder::leaked".to_owned()])
    );
    assert!(keys("tuple-return-indexed").is_empty());
    let unwired = keys("unwired-code");
    assert!(
        !unwired.iter().any(|k| k.contains("hooks")),
        "dev-only feature hook reported as unwired: {unwired:?}"
    );
}

#[test]
fn time_in_test_env_gate_wrappers_closures_and_runners() {
    let root = workspace("prec_clock", None);
    fs::write(
        root.join("src/lib.rs"),
        r#"pub fn live(key: &str) -> bool {
    std::env::var(key).is_ok()
}

pub fn live_archive(what: &str) -> Option<String> {
    if !live(what) {
        return None;
    }
    Some("http://127.0.0.1:8545".to_owned())
}

pub fn always_none() -> Option<String> {
    None
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("tests/timing.rs"),
        r#"use std::time::Duration;

fn archive_url() -> Option<String> {
    prec_clock::live_archive("LIVE_FORK")
}

fn archive_in_closure(key: &str) -> Option<String> {
    prec_clock::live("LIVE_FORK").then(|| std::env::var(key).unwrap_or_default())
}

fn fake_gate() -> Option<String> {
    prec_clock::always_none()
}

async fn exclusive_fork_helper() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

async fn shared_runner(tag: &str) {
    let Some(_url) = archive_url() else {
        return;
    };
    let _ = tag;
    exclusive_fork_helper().await;
}

async fn opt_runner(tag: &str) -> Option<()> {
    let _url = archive_in_closure(tag)?;
    exclusive_fork_helper().await;
    Some(())
}

async fn mixed_helper() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn wrapped_env_gate_is_skipped() {
    let Some(_url) = archive_url() else {
        return;
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn closure_env_gate_is_skipped() {
    let Some(_url) = archive_in_closure("RPC") else {
        return;
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn runner_delegated_env_gate_is_skipped() {
    shared_runner("arb").await;
}

#[tokio::test]
async fn try_opt_runner_env_gate_is_skipped() {
    let Some(()) = opt_runner("RPC").await else {
        return;
    };
    exclusive_fork_helper().await;
}

#[tokio::test]
async fn fake_gate_is_still_reported() {
    let Some(_url) = fake_gate() else {
        return;
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn ungated_test_keeps_mixed_helper_reported() {
    mixed_helper().await;
}
"#,
    )
    .unwrap();

    let found: BTreeSet<String> = reports(root, "time-in-test")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "prec_clock::fake_gate_is_still_reported".to_owned(),
            "prec_clock::mixed_helper".to_owned(),
        ])
    );
}

const SIG_CORE_INV_SRC: &str = "pub trait Market {
    fn px(&self) -> u64;
}

pub struct LocalType {
    pub a: u64,
}

impl Market for LocalType {
    fn px(&self) -> u64 {
        self.a
    }
}

pub fn entry<M: Market>(m: &M) -> u64 {
    forwarded_helper(m)
}

fn forwarded_helper<M: Market>(m: &M) -> u64 {
    m.px()
}

pub fn cross_crate_only<M: Market>(m: &M) -> u64 {
    m.px()
}

pub fn std_only<T: Default>(x: T) -> T {
    x
}

pub trait LocalOnly {
    fn val(&self) -> u64;
}

impl LocalOnly for LocalType {
    fn val(&self) -> u64 {
        self.a
    }
}

pub fn fieldless_fake_only<M: LocalOnly>(m: &M) -> u64 {
    m.val()
}

pub fn use_local() -> u64 {
    fieldless_fake_only(&LocalType { a: 7 })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RealFake {
        v: u64,
    }
    impl Market for RealFake {
        fn px(&self) -> u64 {
            self.v
        }
    }

    struct EmptyFake;
    impl LocalOnly for EmptyFake {
        fn val(&self) -> u64 {
            0
        }
    }

    #[test]
    fn exercises_generics() {
        assert_eq!(entry(&RealFake { v: 3 }), 3);
        assert_eq!(fieldless_fake_only(&EmptyFake), 0);
    }
}
";

const SIG_LENDING_APP_SRC: &str = "struct Live {
    v: u64,
}

impl core_inv::Market for Live {
    fn px(&self) -> u64 {
        self.v
    }
}

fn downstream_single<T>(x: T) -> T {
    x
}

pub fn run() -> u64 {
    let live = Live { v: 10 };
    let local = downstream_single(core_inv::LocalType { a: 2 });
    core_inv::entry(&live)
        + core_inv::cross_crate_only(&live)
        + core_inv::std_only(1u64)
        + core_inv::use_local()
        + local.a
}
";

#[test]
fn single_instantiation_generic_test_param_propagation_and_cross_crate() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"core_inv\", \"lending_app\"]\nresolver = \"2\"\n",
    )
    .unwrap();

    let core_inv = root.join("core_inv");
    fs::create_dir_all(core_inv.join("src")).unwrap();
    fs::write(
        core_inv.join("Cargo.toml"),
        "[package]\nname = \"core_inv\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
    )
    .unwrap();
    fs::write(core_inv.join("src/lib.rs"), SIG_CORE_INV_SRC).unwrap();

    let lending_app = root.join("lending_app");
    fs::create_dir_all(lending_app.join("src")).unwrap();
    fs::write(
        lending_app.join("Cargo.toml"),
        "[package]\nname = \"lending_app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncore_inv = { path = \"../core_inv\" }\n",
    )
    .unwrap();
    fs::write(lending_app.join("src/lib.rs"), SIG_LENDING_APP_SRC).unwrap();

    let found: BTreeSet<String> = reports(root, "single-instantiation-generic")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "core_inv::fieldless_fake_only<M>".to_owned(),
            "core_inv::std_only<T>".to_owned(),
            "lending_app::downstream_single<T>".to_owned(),
        ])
    );
}

const PANIC_PROOFS_BATCH_SRC: &str = r#"use std::collections::HashMap;
use std::ops::{Deref, Index};

pub struct ByteBuf(Vec<u8>);
impl Deref for ByteBuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

pub struct Addr([u8; 20]);
impl Addr {
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}
impl<I> Index<I> for Addr
where
    [u8; 20]: Index<I>,
{
    type Output = <[u8; 20] as Index<I>>::Output;
    fn index(&self, idx: I) -> &Self::Output {
        &self.0[idx]
    }
}

pub fn safe_windows_closure(code: &[u8]) -> bool {
    code.windows(5).any(|w| w[0] == 1 && w[1..] == [2, 3, 4, 5])
}

pub fn safe_chunks_exact_filter_map(code: &[u8]) -> Vec<u8> {
    code.chunks_exact(4)
        .filter(|w| w[0] > 0)
        .map(|w| w[3])
        .collect()
}

pub fn safe_deref_slice_min(raw: &ByteBuf) -> &[u8] {
    &raw[..32.min(raw.len())]
}

pub fn safe_as_slice_and_range_add(
    code: &mut [u8],
    o: usize,
    addr: &Addr,
) -> Result<(), &'static str> {
    let word = code.get_mut(o..o + 32).ok_or("oob")?;
    word[..12].fill(0);
    word[12..].copy_from_slice(addr.as_slice());
    Ok(())
}

pub fn safe_insert_zero_temp(map: &mut HashMap<u32, Vec<u32>>, k: u32, v: u32) {
    map.entry(k).or_default().insert(0, v);
}

pub fn safe_commutative_add(arr: &[u8; 3], flag: bool) -> u8 {
    arr[1 + usize::from(flag)]
}

pub fn safe_saturating_sub_drain(v: &mut Vec<u32>) {
    v.drain(..v.len().saturating_sub(4));
}

pub fn safe_str_split_at_find(s: &str) -> Result<(&str, &str), ()> {
    let i = s.find(':').ok_or(())?;
    Ok(s.split_at(i))
}

pub fn safe_rotate_right_inclusive(xs: &mut [u32], best: Option<usize>) {
    if let Some(ahead) = best.and_then(|i| xs.get_mut(..=i)) {
        ahead.rotate_right(1);
    }
}

pub fn safe_position_or_else(xs: &mut Vec<u32>) -> Option<u32> {
    let i = xs
        .iter()
        .position(|&x| x == 1)
        .or_else(|| xs.iter().position(|&x| x == 2))?;
    Some(xs.remove(i))
}

pub fn safe_position_unwrap_or_zero(xs: &mut Vec<u32>) {
    while !xs.is_empty() {
        let i = xs.iter().position(|&x| x == 1).unwrap_or(0);
        xs.remove(i);
    }
}

pub fn safe_enumerate_find(xs: &mut Vec<u32>) {
    if let Some((i, _)) = xs.iter_mut().enumerate().find(|(_, x)| **x == 1) {
        xs.remove(i);
    }
}

pub fn safe_enumerate_max_by_map(xs: &mut Vec<u32>) -> Option<u32> {
    let Some(i) = xs
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.cmp(b.1))
        .map(|(i, _)| i)
    else {
        return None;
    };
    Some(xs.remove(i))
}

pub fn safe_let_else_as_mut_take(opt: &mut Option<u32>) -> u32 {
    let Some(_) = opt.as_mut() else {
        return 0;
    };
    opt.take().expect("checked above")
}

pub fn safe_push_last_mut(out: &mut Vec<u32>, x: u32) -> &mut u32 {
    out.push(x);
    out.last_mut().unwrap()
}

pub fn safe_if_is_none_or_push_last_mut(out: &mut Vec<u32>, x: u32) -> &mut u32 {
    if out.last().is_none_or(|&y| y != x) {
        out.push(x);
    }
    out.last_mut().expect("pushed above")
}

pub fn bad_chunks_non_exact(code: &[u8]) -> bool {
    code.chunks(4).any(|w| w[3] == 0)
}

pub fn bad_as_slice_mismatch(
    code: &mut [u8],
    o: usize,
    addr: &Addr,
) -> Result<(), &'static str> {
    let word = code.get_mut(o..o + 32).ok_or("oob")?;
    word[10..].copy_from_slice(addr.as_slice());
    Ok(())
}

pub fn bad_insert_one_temp(map: &mut HashMap<u32, Vec<u32>>, k: u32, v: u32) {
    map.entry(k).or_default().insert(1, v);
}

pub fn bad_commutative_add_oob(arr: &[u8; 2], flag: bool) -> u8 {
    arr[1 + usize::from(flag)]
}

pub fn bad_str_split_at_unchecked(s: &str, i: usize) -> (&str, &str) {
    s.split_at(i)
}

pub fn bad_rotate_right_two(xs: &mut [u32], best: Option<usize>) {
    if let Some(ahead) = best.and_then(|i| xs.get_mut(..=i)) {
        ahead.rotate_right(2);
    }
}

pub fn bad_position_unwrap_or_zero_empty(xs: &mut Vec<u32>) -> u32 {
    let i = xs.iter().position(|&x| x == 1).unwrap_or(0);
    xs.remove(i)
}

pub fn bad_push_then_clear(out: &mut Vec<u32>, x: u32) -> &mut u32 {
    out.push(x);
    out.clear();
    out.last_mut().unwrap()
}
"#;

#[test]
fn panic_reachable_local_proofs_batch() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"proofs_batch\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), PANIC_PROOFS_BATCH_SRC).unwrap();

    let found: BTreeSet<String> = panic_reports(root).into_iter().map(|d| d.key).collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "proofs_batch::<Addr as Index<I>>::index".to_owned(),
            "proofs_batch::bad_as_slice_mismatch".to_owned(),
            "proofs_batch::bad_chunks_non_exact".to_owned(),
            "proofs_batch::bad_commutative_add_oob".to_owned(),
            "proofs_batch::bad_insert_one_temp".to_owned(),
            "proofs_batch::bad_position_unwrap_or_zero_empty".to_owned(),
            "proofs_batch::bad_push_then_clear".to_owned(),
            "proofs_batch::bad_rotate_right_two".to_owned(),
            "proofs_batch::bad_str_split_at_unchecked".to_owned(),
        ])
    );
}

const TARGETED_PLAN_SRC: &str = "pub(crate) struct Plan {
    pub(super) hidden: u32,
    pub(super) same: u32,
}

impl Plan {
    pub fn new(hidden: u32, same: u32) -> Self {
        Self { hidden, same }
    }

    pub fn hidden(&self) -> u32 {
        self.hidden
    }

    pub(in crate::outer) fn hidden_outer(&self) -> u32 {
        self.hidden
    }

    pub(super) fn same(&self) -> u32 {
        self.same
    }
}
";

const TARGETED_CHILD_SRC: &str = "use std::sync::Mutex;

#[derive(Clone, Copy)]
pub struct Pulse(u32);
impl Pulse {
    pub fn tag(&self) -> u32 {
        self.0
    }
}

pub struct Site {
    id: u64,
}
impl Site {
    pub fn id(&self) -> u64 {
        self.id
    }
}

pub struct Child {
    secret: u32,
    pub pulse: Pulse,
    pub site: &'static Site,
    pub items: Vec<u32>,
    pub mutated: Vec<u32>,
    pub locked: Mutex<u32>,
}

impl Child {
    pub fn new(site: &'static Site) -> Self {
        Self {
            secret: 1,
            pulse: Pulse(1),
            site,
            items: vec![1, 2],
            mutated: vec![],
            locked: Mutex::new(0),
        }
    }

    pub fn tick(&mut self) -> u32 {
        self.secret += 1;
        self.secret
    }
}
";

const TARGETED_LIB_SRC: &str = r#"mod child;
mod cyc_x;
mod cyc_y;
pub mod host;
pub mod outer;

pub struct Parent {
    child: child::Child,
    counter: u32,
}

impl Parent {
    pub fn read_only_in_mut(&mut self) -> u64 {
        self.counter += 1;
        let a = self.child.pulse.tag() as u64;
        let b = self.child.site.id();
        let c: u64 = self.child.items.iter().copied().map(u64::from).sum();
        a + b + c
    }

    pub fn real_leaks(&mut self) {
        self.child.mutated.push(1);
        if let Ok(mut g) = self.child.locked.lock() {
            *g += 1;
        } else {
            self.child.mutated.clear();
        }
    }
}

pub(crate) struct InternalApi;
impl InternalApi {
    pub fn ok_internal() -> Result<(), String> {
        Err("internal".to_owned())
    }
}

pub struct PublicApi;
impl PublicApi {
    pub fn bad_public() -> Result<(), String> {
        Err("public".to_owned())
    }
}

pub fn fmt_bp(n: f64) -> String {
    format!("{n:.1} bp")
}

pub fn real_dup_a(xs: &[u32]) -> u32 {
    let mut total = 0;
    for &x in xs {
        if x > 10 {
            total += x * 2 + 1;
        } else {
            total += x + 3;
        }
    }
    total
}

pub fn silent_as_deref_handled(r: Result<Vec<u8>, std::io::Error>) -> Result<usize, std::io::Error> {
    let n = r.as_deref().unwrap_or_default().len();
    let v = r?;
    Ok(n + v.len())
}

pub fn silent_as_deref_dropped(r: Result<Vec<u8>, std::io::Error>) -> usize {
    r.as_deref().unwrap_or_default().len()
}

pub fn touch() -> u32 {
    let _ = InternalApi::ok_internal();
    cyc_x::fx(2)
}
"#;

const TARGETED_PEER_SRC: &str = r#"pub fn fmt_pct(n: f64) -> String {
    format!("{n:.1}%")
}

pub fn real_dup_b(xs: &[u32]) -> u32 {
    let mut total = 0;
    for &x in xs {
        if x > 10 {
            total += x * 2 + 1;
        } else {
            total += x + 3;
        }
    }
    total
}
"#;

#[test]
fn targeted_lint_fixes_field_leak_accessor_stringly_cycle_dup_silent() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"targeted\", \"peer\"]\nresolver = \"2\"\n",
    )
    .unwrap();

    let pkg = root.join("targeted");
    fs::create_dir_all(pkg.join("src/host")).unwrap();
    fs::create_dir_all(pkg.join("src/outer/parts/plan")).unwrap();
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"targeted\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/host/a.rs"),
        "impl super::Host { pub(super) fn alpha(&self) -> u32 { self.beta() + 1 } }\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/host/b.rs"),
        "impl super::Host { pub(super) fn beta(&self) -> u32 { if self.n > 0 { self.alpha() } else { 0 } } }\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/host/mod.rs"),
        "mod a;\nmod b;\npub struct Host { pub(crate) n: u32 }\nimpl Host { pub fn run(&self) -> u32 { self.alpha() } }\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/cyc_x.rs"),
        "pub fn fx(n: u32) -> u32 { if n > 0 { crate::cyc_y::fy(n - 1) } else { 0 } }\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/cyc_y.rs"),
        "pub fn fy(n: u32) -> u32 { if n > 0 { crate::cyc_x::fx(n - 1) } else { 0 } }\n",
    )
    .unwrap();
    fs::write(pkg.join("src/outer/parts/plan/mod.rs"), TARGETED_PLAN_SRC).unwrap();
    fs::write(
        pkg.join("src/outer/parts/mod.rs"),
        "pub(crate) mod plan;\npub fn use_same(p: &plan::Plan) -> u32 { p.same() }\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/outer/mod.rs"),
        "pub(crate) mod parts;\npub fn use_plan(p: &parts::plan::Plan) -> u32 { p.hidden() + p.hidden_outer() + parts::use_same(p) }\n",
    )
    .unwrap();
    fs::write(pkg.join("src/child.rs"), TARGETED_CHILD_SRC).unwrap();
    fs::write(pkg.join("src/lib.rs"), TARGETED_LIB_SRC).unwrap();

    let peer = root.join("peer");
    fs::create_dir_all(peer.join("src")).unwrap();
    fs::write(
        peer.join("Cargo.toml"),
        "[package]\nname = \"peer\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(peer.join("src/lib.rs"), TARGETED_PEER_SRC).unwrap();

    let keys = |rule: &str| -> BTreeSet<String> {
        reports(root.clone(), rule)
            .into_iter()
            .map(|d| d.key)
            .collect()
    };
    assert_eq!(
        keys("field-leak"),
        BTreeSet::from([
            "targeted::child::Child::locked".to_owned(),
            "targeted::child::Child::mutated".to_owned(),
        ])
    );
    assert_eq!(
        keys("accessor-beside-pub-field"),
        BTreeSet::from(["targeted::outer::parts::plan::Plan::same".to_owned()])
    );
    assert_eq!(
        keys("stringly-error"),
        BTreeSet::from(["targeted::PublicApi::bad_public".to_owned()])
    );
    assert_eq!(
        keys("module-cycle"),
        BTreeSet::from(["targeted::cyc_x,targeted::cyc_y".to_owned()])
    );
    assert_eq!(
        keys("duplicate-body"),
        BTreeSet::from(["peer::real_dup_b,targeted::real_dup_a".to_owned()])
    );
    assert_eq!(
        keys("silent-error"),
        BTreeSet::from([
            "targeted::silent_as_deref_dropped".to_owned(),
            "targeted::touch".to_owned(),
        ])
    );
}

#[test]
fn higher_ranked_fn_ptr_and_dyn_fn_do_not_ice() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"hrtb_repro\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        root.join("src/owner.rs"),
        "use std::cell::Cell;

pub struct JoinRequest<'a> {
    pub name: &'a str,
}

pub struct Handlers {
    secret: u32,
    pub on_join: fn(JoinRequest<'_>),
    pub on_cell: fn(&Cell<u32>),
    pub dyn_cb: Box<dyn for<'a> Fn(JoinRequest<'a>)>,
    pub shared_cell: Cell<u32>,
}

impl Handlers {
    pub fn secret(&self) -> u32 {
        self.secret + self.shared_cell.get()
    }

    pub fn on_join(&self) -> fn(JoinRequest<'_>) {
        self.on_join
    }

    pub fn on_cell(&self) -> fn(&Cell<u32>) {
        self.on_cell
    }

    pub fn dyn_cb(&self) -> &dyn for<'a> Fn(JoinRequest<'a>) {
        &*self.dyn_cb
    }

    pub fn shared_cell(&self) -> &Cell<u32> {
        &self.shared_cell
    }
}
",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub mod owner;

pub fn run(handlers: &owner::Handlers) {
    let _ = handlers.secret();
    let _ = handlers.on_join();
    let _ = handlers.on_cell();
    let _ = handlers.dyn_cb();
    handlers.shared_cell().set(1);
    handlers.shared_cell.set(2);
}
",
    )
    .unwrap();

    let found: BTreeSet<String> = reports(root, "field-leak")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert!(
        found.contains("hrtb_repro::owner::Handlers::shared_cell"),
        "real Cell interior mutability must still be caught, got: {found:?}"
    );
    assert!(
        !found.contains("hrtb_repro::owner::Handlers::on_cell"),
        "fn(&Cell<u32>) pointer itself is Copy + Freeze, got: {found:?}"
    );
}

const SHIM_BASE_SRC: &str = "#[derive(Default, Clone, Copy)]
pub struct FieldTarget;
#[derive(Default, Clone, Copy)]
pub struct ConstTarget;
#[derive(Default, Clone, Copy)]
pub struct TraitTarget;
#[derive(Default, Clone, Copy)]
pub struct PrivateTarget;
#[derive(Default, Clone, Copy)]
pub struct UnusedStructTarget;
#[derive(Default, Clone, Copy)]
pub struct TwoPathsTarget;
#[derive(Default, Clone, Copy)]
pub struct Selector;
#[derive(Default, Clone, Copy)]
pub struct Native;
#[derive(Default, Clone, Copy)]
pub struct Lone;
#[derive(Default, Clone, Copy)]
pub struct CommentedTarget;
";

const SHIM_FACADE_SRC: &str = r#"pub type FieldAlias = base::FieldTarget;
pub type ConstAlias = base::ConstTarget;
pub type TraitAlias = base::TraitTarget;
pub type PrivateAlias = base::PrivateTarget;
pub type UnusedStructAlias = base::UnusedStructTarget;
pub use base::TwoPathsTarget;

#[derive(Default)]
pub struct Plugin {
    pub field: FieldAlias,
}

#[derive(Default)]
pub struct WithPrivate {
    private_field: PrivateAlias,
}

impl WithPrivate {
    pub fn touch(&self) -> bool {
        let _ = &self.private_field;
        true
    }
}

pub struct UnusedPlugin {
    pub field: UnusedStructAlias,
}

pub struct DualPlugin {
    pub field: TwoPathsTarget,
}

pub const DEFAULT_CFG: ConstAlias = base::ConstTarget;

pub trait Service {
    fn handle(&self, arg: TraitAlias);
}

// Complementary cfg pair (pub type) without any signature in facade: must NOT report.
#[cfg(feature = "t")]
pub type ServerSelector = base::Selector;
#[cfg(not(feature = "t"))]
pub type ServerSelector = base::Native;

// Complementary cfg pair (pub use): must NOT report.
#[cfg(feature = "t")]
pub use base::Selector as UseSelector;
#[cfg(not(feature = "t"))]
pub use base::Native as UseSelector;

// Standalone cfg alias (no sibling): MUST still report.
#[cfg(feature = "t")]
pub type LoneCfg = base::Lone;

// Commented-out sibling must NOT fool detection: MUST still report.
#[cfg(feature = "t")]
pub type CommentedCfg = base::CommentedTarget;
// #[cfg(not(feature = "t"))]
// pub type CommentedCfg = base::Native;
"#;

const SHIM_APP_SRC: &str = "use base::TwoPathsTarget as DirectTwo;
use facade::{
    CommentedCfg, DEFAULT_CFG, DualPlugin, FieldAlias, LoneCfg, Plugin, ServerSelector, Service,
    TraitAlias, TwoPathsTarget, UseSelector, WithPrivate,
};

struct Impl;
impl Service for Impl {
    fn handle(&self, _arg: TraitAlias) {}
}

fn main() {
    let p = Plugin {
        field: FieldAlias::default(),
    };
    let w = WithPrivate::default();
    let _ = (p.field, w.touch(), DEFAULT_CFG);
    Impl.handle(TraitAlias::default());
    let d = DualPlugin {
        field: TwoPathsTarget::default(),
    };
    let _ = (d.field, DirectTwo::default());
    let _ = (
        ServerSelector::default(),
        UseSelector::default(),
        LoneCfg::default(),
        CommentedCfg::default(),
    );
}
";

#[test]
fn shim_reexport_counts_pub_fields_consts_and_traits_and_skips_cfg_siblings() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"base\", \"facade\", \"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    for pkg in ["base", "facade", "app"] {
        fs::create_dir_all(root.join(pkg).join("src")).unwrap();
    }
    fs::write(
        root.join("base/Cargo.toml"),
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("base/src/lib.rs"), SHIM_BASE_SRC).unwrap();
    fs::write(
        root.join("facade/Cargo.toml"),
        "[package]\nname = \"facade\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\ndefault = [\"t\"]\nt = []\n\n[dependencies]\nbase = { path = \"../base\" }\n",
    )
    .unwrap();
    fs::write(root.join("facade/src/lib.rs"), SHIM_FACADE_SRC).unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nbase = { path = \"../base\" }\nfacade = { path = \"../facade\" }\n",
    )
    .unwrap();
    fs::write(root.join("app/src/main.rs"), SHIM_APP_SRC).unwrap();

    let found: BTreeSet<String> = reports(root, "shim-reexport")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "facade::CommentedCfg".to_owned(),
            "facade::LoneCfg".to_owned(),
            "facade::PrivateAlias".to_owned(),
            "facade::TwoPathsTarget".to_owned(),
            "facade::UnusedStructAlias".to_owned(),
        ])
    );
}

const TRACING_STUB_SRC: &str = "use core::marker::PhantomData;

pub mod span {
    use core::marker::PhantomData;

    pub struct Span;

    pub struct Entered<'a>(PhantomData<&'a ()>);
    impl Drop for Entered<'_> {
        fn drop(&mut self) {}
    }

    pub struct EnteredSpan(PhantomData<*const ()>);
    impl Drop for EnteredSpan {
        fn drop(&mut self) {}
    }

    impl Span {
        pub fn new() -> Self { Self }
        pub fn enter(&self) -> Entered<'_> { Entered(PhantomData) }
        pub fn entered(self) -> EnteredSpan { EnteredSpan(PhantomData) }
        pub fn in_scope<F: FnOnce() -> T, T>(&self, f: F) -> T {
            let _g = self.enter();
            f()
        }
    }
}

pub use span::Span;
";

const LOCK_API_STUB_SRC: &str = "use core::marker::PhantomData;

pub struct MutexGuard<'a, T>(PhantomData<&'a T>);
impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {}
}

pub struct Mutex<T>(T);
impl<T> Mutex<T> {
    pub fn new(v: T) -> Self { Self(v) }
    pub fn lock(&self) -> MutexGuard<'_, T> { MutexGuard(PhantomData) }
}
";

const HELD_AWAIT_APP_SRC: &str = "use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, RwLock};
use std::task::{Context, Poll};

struct YieldOnce(bool);
impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            Poll::Pending
        }
    }
}

async fn yield_now() {
    YieldOnce(false).await;
}

pub struct ThreadGuard;
impl Drop for ThreadGuard {
    fn drop(&mut self) {}
}

struct SpanHolder(tracing::span::EnteredSpan);

// --- Positive cases (MUST report) ---

pub async fn bad_entered_span() {
    let _g = tracing::Span::new().entered();
    yield_now().await;
}

pub async fn bad_enter_ref() {
    let span = tracing::Span::new();
    let _g = span.enter();
    yield_now().await;
}

pub async fn bad_std_mutex(m: &Mutex<u32>) {
    let _g = m.lock().unwrap();
    yield_now().await;
}

pub fn bad_rwlock_in_async_block(rw: &RwLock<u32>) -> impl Future<Output = ()> + '_ {
    async move {
        let _g = rw.write().unwrap();
        yield_now().await;
    }
}

pub async fn bad_if_let_temp_lock(m: &Mutex<Option<u32>>) {
    if let Some(_v) = m.lock().unwrap().as_ref() {
        yield_now().await;
    }
}

pub async fn bad_refcell_borrow(c: &RefCell<u32>) {
    let _b = c.borrow_mut();
    yield_now().await;
}

pub async fn bad_wrapped_span() {
    let _h = SpanHolder(tracing::Span::new().entered());
    yield_now().await;
}

pub async fn bad_lock_api_mutex(m: &lock_api::Mutex<u32>) {
    let _g = m.lock();
    yield_now().await;
}

pub async fn bad_custom_guard() {
    let _g = ThreadGuard;
    yield_now().await;
}

// --- Negative cases (MUST stay silent) ---

pub async fn ok_scoped_block() {
    {
        let _g = tracing::Span::new().entered();
        let _ = &_g;
    }
    yield_now().await;
}

pub async fn ok_explicit_drop() {
    let g = tracing::Span::new().entered();
    drop(g);
    yield_now().await;
}

pub async fn ok_discard_immediate() {
    let _ = tracing::Span::new().entered();
    yield_now().await;
}

pub async fn ok_temp_mutex_extracted(m: &Mutex<u32>) -> u32 {
    let val = *m.lock().unwrap();
    yield_now().await;
    val
}

pub async fn ok_in_scope() {
    let span = tracing::Span::new();
    span.in_scope(|| 42);
    yield_now().await;
}

pub async fn ok_suppressed() {
    SUPPRESS_HELD_AWAIT
    let _g = tracing::Span::new().entered();
    yield_now().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_async_is_ignored() {
        let _fut = async {
            let _g = tracing::Span::new().entered();
            yield_now().await;
        };
    }
}
";

#[test]
fn held_across_await_catches_guards_and_respects_drops_and_models() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"tracing\", \"lock_api\", \"app\"]\nresolver = \"2\"\n\n[workspace.metadata.korsai.models.held_across_await]\ntypes = [\"app::ThreadGuard\"]\n",
    )
    .unwrap();
    for pkg in ["tracing", "lock_api", "app"] {
        fs::create_dir_all(root.join(pkg).join("src")).unwrap();
    }
    fs::write(
        root.join("tracing/Cargo.toml"),
        "[package]\nname = \"tracing\"\nversion = \"0.1.40\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("tracing/src/lib.rs"), TRACING_STUB_SRC).unwrap();
    fs::write(
        root.join("lock_api/Cargo.toml"),
        "[package]\nname = \"lock_api\"\nversion = \"0.4.12\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("lock_api/src/lib.rs"), LOCK_API_STUB_SRC).unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ntracing = { path = \"../tracing\" }\nlock_api = { path = \"../lock_api\" }\n",
    )
    .unwrap();
    let app_src = HELD_AWAIT_APP_SRC.replace(
        "SUPPRESS_HELD_AWAIT",
        concat!(
            "// korsai",
            "-ignore[held-across-await]: single-task executor"
        ),
    );
    fs::write(root.join("app/src/lib.rs"), app_src).unwrap();

    let found: BTreeSet<String> = reports(root, "held-across-await")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "app::bad_custom_guard:app::ThreadGuard".to_owned(),
            "app::bad_enter_ref:tracing::span::Entered".to_owned(),
            "app::bad_entered_span:tracing::span::EnteredSpan".to_owned(),
            "app::bad_if_let_temp_lock:std::sync::MutexGuard".to_owned(),
            "app::bad_lock_api_mutex:lock_api::MutexGuard".to_owned(),
            "app::bad_refcell_borrow:core::cell::RefMut".to_owned(),
            "app::bad_rwlock_in_async_block:std::sync::RwLockWriteGuard".to_owned(),
            "app::bad_std_mutex:std::sync::MutexGuard".to_owned(),
            "app::bad_wrapped_span:tracing::span::EnteredSpan".to_owned(),
        ])
    );
}

const MADSIM_STUB_SRC: &str = "
pub use madsim_macros::test;

pub mod runtime {
    pub struct Runtime;
    impl Runtime {
        pub fn new() -> Self { Self }
        pub fn block_on<F: FnOnce()>(&self, f: F) { f(); }
    }

    pub struct Builder;
    impl Builder {
        pub fn from_env() -> Self { Self }
        pub fn run<F: FnOnce()>(&self, f: F) { f(); }
    }
}
";

const MADSIM_APP_SRC: &str = "
#[cfg(test)]
mod tests {
    use std::time::Duration;

    trait Pinger {
        fn ping(&self);
    }

    struct SimPinger;
    impl Pinger for SimPinger {
        fn ping(&self) {
            tokio::time::sleep(Duration::from_millis(50));
        }
    }

    fn connect_throttled() {
        tokio::time::sleep(Duration::from_millis(25));
    }

    #[madsim::test]
    fn madsim_attr_pauses_direct_and_helpers() {
        tokio::time::sleep(Duration::from_millis(50));
        connect_throttled();
        SimPinger.ping();
    }

    #[test]
    fn madsim_runtime_pauses_tokio_sleep() {
        let rt = madsim::runtime::Runtime::new();
        rt.block_on(|| {
            tokio::time::sleep(Duration::from_millis(50));
        });
    }

    #[test]
    fn madsim_builder_pauses_tokio_sleep() {
        madsim::runtime::Builder::from_env().run(|| {
            tokio::time::sleep(Duration::from_millis(50));
        });
    }

    #[madsim::test]
    fn madsim_still_flags_os_thread_sleep() {
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn unpaused_tokio_sleep_still_flagged() {
        tokio::time::sleep(Duration::from_millis(50));
    }
}
";

#[test]
fn madsim_time_in_test_pauses_tests_and_helpers() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"tokio\", \"madsim-macros\", \"madsim\", \"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    for pkg in ["tokio", "madsim-macros", "madsim", "app"] {
        fs::create_dir_all(root.join(pkg).join("src")).unwrap();
    }
    fs::write(
        root.join("tokio/Cargo.toml"),
        "[package]\nname = \"tokio\"\nversion = \"1.40.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        root.join("tokio/src/lib.rs"),
        "pub mod time { use std::time::Duration; pub fn sleep(_d: Duration) {} }\n",
    )
    .unwrap();
    fs::write(
        root.join("madsim-macros/Cargo.toml"),
        "[package]\nname = \"madsim-macros\"\nversion = \"0.2.30\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n",
    )
    .unwrap();
    fs::write(
        root.join("madsim-macros/src/lib.rs"),
        r##"
use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn test(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut out = "#[test]\n".to_owned();
    out.push_str(&item.to_string());
    out.parse().unwrap()
}
"##,
    )
    .unwrap();
    fs::write(
        root.join("madsim/Cargo.toml"),
        "[package]\nname = \"madsim\"\nversion = \"0.2.30\"\nedition = \"2024\"\n\n[dependencies]\nmadsim-macros = { path = \"../madsim-macros\" }\n",
    )
    .unwrap();
    fs::write(root.join("madsim/src/lib.rs"), MADSIM_STUB_SRC).unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ntokio = { path = \"../tokio\" }\nmadsim = { path = \"../madsim\" }\n",
    )
    .unwrap();
    fs::write(root.join("app/src/lib.rs"), MADSIM_APP_SRC).unwrap();

    let found: BTreeSet<String> = reports(root, "time-in-test")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "app::tests::madsim_still_flags_os_thread_sleep".to_owned(),
            "app::tests::unpaused_tokio_sleep_still_flagged".to_owned(),
        ])
    );
}

const PANIC_OPTIONS_APP_SRC: &str = r#"
use std::sync::Mutex;

pub fn lock_expect(m: &Mutex<u32>) -> u32 {
    *m.lock().expect("not poisoned")
}

pub fn lock_unwrap(m: &Mutex<u32>) -> u32 {
    *m.lock().unwrap()
}

pub fn parse_unwrap(s: &str) -> u32 {
    s.parse::<u32>().unwrap()
}

pub fn option_unwrap(x: Option<u32>) -> u32 {
    x.unwrap()
}

pub fn option_expect_reason(x: Option<u32>) -> u32 {
    x.expect("caller guarantees value")
}

pub fn option_expect_empty(x: Option<u32>) -> u32 {
    x.expect("   ")
}

pub fn slice_index(s: &[u32], i: usize) -> u32 {
    s[i]
}

pub fn assert_invariant(x: u32) {
    assert!(x > 0);
}

macro_rules! bail_unreachable {
    () => {
        unreachable!("via macro")
    };
}

pub fn unreachable_bare(x: u32) -> u32 {
    if x == 0 { unreachable!() } else { x }
}

pub fn unreachable_branch(x: u32) -> u32 {
    if x == 0 { unreachable!("handled earlier") } else { x }
}

pub fn unreachable_in_macro(x: u32) -> u32 {
    if x == 0 { bail_unreachable!() } else { x }
}

pub fn explicit_panic(x: u32) -> u32 {
    if x == 0 { panic!("zero rejected") } else { x }
}

pub fn todo_stub() -> u32 {
    todo!()
}

pub fn todo_msg() -> u32 {
    todo!("later")
}

pub fn unimplemented_msg() -> u32 {
    unimplemented!("not yet")
}
"#;

#[test]
fn panic_reachable_from_pub_ignore_options() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("app/src/lib.rs"), PANIC_OPTIONS_APP_SRC).unwrap();

    let run_with = |extra: &str| -> BTreeSet<String> {
        fs::write(
            root.join("Cargo.toml"),
            format!("[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n{extra}"),
        )
        .unwrap();
        reports(root.clone(), "panic-reachable-from-pub")
            .into_iter()
            .map(|d| d.key)
            .collect()
    };

    let all: BTreeSet<String> = [
        "app::assert_invariant",
        "app::bail_unreachable!",
        "app::explicit_panic",
        "app::lock_expect",
        "app::lock_unwrap",
        "app::option_expect_empty",
        "app::option_expect_reason",
        "app::option_unwrap",
        "app::parse_unwrap",
        "app::slice_index",
        "app::todo_msg",
        "app::todo_stub",
        "app::unimplemented_msg",
        "app::unreachable_bare",
        "app::unreachable_branch",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let without = |drop: &[&str]| -> BTreeSet<String> {
        all.iter()
            .filter(|k| !drop.contains(&k.as_str()))
            .cloned()
            .collect()
    };
    let allow_cfg = |items: &str| {
        format!("\n[workspace.metadata.korsai.rules.panic-reachable-from-pub]\nallow = [{items}]\n")
    };

    assert_eq!(run_with(""), all);
    assert_eq!(
        run_with(&allow_cfg("\"expect\"")),
        without(&["app::lock_expect", "app::option_expect_reason"])
    );
    assert_eq!(
        run_with(&allow_cfg("\"poisoned\"")),
        without(&["app::lock_expect", "app::lock_unwrap"])
    );
    // allow = ["unreachable"] alone must silence bare, formatted, and macro-wrapped unreachable!.
    assert_eq!(
        run_with(&allow_cfg("\"unreachable\"")),
        without(&[
            "app::bail_unreachable!",
            "app::unreachable_bare",
            "app::unreachable_branch",
        ])
    );
    // allow = ["panic"] alone must only silence explicit panic!, not unreachable!/todo!/unimplemented!.
    assert_eq!(
        run_with(&allow_cfg("\"panic\"")),
        without(&["app::explicit_panic"])
    );
    assert_eq!(
        run_with(&allow_cfg("\"assert\", \"indexing\"")),
        without(&["app::assert_invariant", "app::slice_index"])
    );
    assert_eq!(
        run_with(
            "\n[workspace.metadata.korsai.rules.panic-reachable-from-pub]\nignore_error_types = [\"std::sync::PoisonError\", \"std::num::ParseIntError\"]\n"
        ),
        without(&["app::lock_expect", "app::lock_unwrap", "app::parse_unwrap"])
    );
}

#[test]
fn tab_indented_lines_align_diagnostic_columns_and_underlines() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        root.join("app/src/lib.rs"),
        "use std::sync::Mutex;\n\npub struct Rpc(Mutex<bool>);\n\nimpl Rpc {\n\tfn notify_reachability(&self, reachable: bool) {\n\t\t*self.0.lock().expect(\"not poisoned\") = reachable;\n\t}\n\n\tpub fn run(&self) {\n\t\tself.notify_reachability(true);\n\t\tself.notify_reachability(false);\n\t}\n}\n",
    )
    .unwrap();

    let cfg = Configuration {
        root,
        only: vec![
            korsai::Lint::BoolLiteralArgument,
            korsai::Lint::PanicReachableFromPub,
        ],
        color: korsai::Color::Never,
        ..Configuration::default()
    };
    let report = korsai::check(&cfg).unwrap();
    let bool_diag = report
        .diagnostics
        .iter()
        .find(|d| d.lint == korsai::Lint::BoolLiteralArgument)
        .expect("expected bool-literal-argument finding");
    let bool_loc = bool_diag.location.as_ref().unwrap();
    // Line 6 is `\tfn notify_reachability(...)`: 1-based character column of `notify_reachability` is 5.
    assert_eq!(bool_loc.line, 6);
    assert_eq!(bool_loc.column, 5);

    let rendered = korsai::render(&cfg, &report).unwrap();
    let lines: Vec<&str> = rendered.lines().collect();

    let assert_underlined = |code_substr: &str, expected_span: &str| {
        let pos = lines
            .iter()
            .position(|line| line.contains(code_substr))
            .unwrap_or_else(|| panic!("missing `{code_substr}` in:\n{rendered}"));
        let code_line = lines[pos];
        let caret_line = lines[pos + 1];
        let code_body = code_line.split_once(" | ").unwrap().1;
        let caret_body = caret_line.split_once(" | ").unwrap().1;
        let first_caret = caret_body.find('^').unwrap();
        let caret_count = caret_body.chars().filter(|&c| c == '^').count();
        let highlighted: String = code_body
            .chars()
            .skip(first_caret)
            .take(caret_count)
            .collect();
        assert_eq!(
            highlighted, expected_span,
            "misaligned underline:\n{code_line}\n{caret_line}"
        );
    };

    assert_underlined("fn notify_reachability", "notify_reachability");
    assert_underlined(
        "self.0.lock().expect(\"not poisoned\")",
        "self.0.lock().expect(\"not poisoned\")",
    );
}

const SERDE_JSON_STUB_SRC: &str = "
pub enum Value {
    Null,
    Bool(bool),
    String(String),
}

pub trait Index {}
impl Index for str {}
impl Index for &str {}
impl Index for String {}
impl Index for usize {}

impl Value {
    pub fn get<I: Index>(&self, _index: I) -> Option<&Value> {
        Some(self)
    }

    pub fn get_mut<I: Index>(&mut self, _index: I) -> Option<&mut Value> {
        Some(self)
    }

    pub fn pointer(&self, _pointer: &str) -> Option<&Value> {
        Some(self)
    }

    pub fn pointer_mut(&mut self, _pointer: &str) -> Option<&mut Value> {
        Some(self)
    }

    pub fn as_str(&self) -> Option<&str> {
        None
    }
}

impl<I: Index> core::ops::Index<I> for Value {
    type Output = Value;
    fn index(&self, _index: I) -> &Value {
        self
    }
}

impl<I: Index> core::ops::IndexMut<I> for Value {
    fn index_mut(&mut self, _index: I) -> &mut Value {
        self
    }
}
";

const UNTYPED_JSON_APP_SRC: &str = r#"
mod gen_code;

use std::collections::HashMap;
use serde_json::Value;

pub fn bad_chained_index(v: &Value) -> Option<&str> {
    v["data"]["user"]["name"].as_str()
}

pub fn bad_index_through_array(v: &Value) -> Option<&str> {
    v["items"][0]["name"].as_str()
}

pub fn bad_chained_get_try(v: &Value) -> Option<&str> {
    v.get("a")?.get("b")?.as_str()
}

pub fn bad_chained_get_and_then(v: &Value) -> Option<&str> {
    v.get("data")
        .and_then(|d| d.get("user"))
        .and_then(|u| u.get("name"))
        .and_then(|n| n.as_str())
}

pub fn bad_chained_match_binding(v: &Value) -> Option<&str> {
    match v.get("data") {
        Some(data) => data.get("user").and_then(|u| u.as_str()),
        None => None,
    }
}

pub fn bad_mut_local_read(mut v: Value) -> Option<bool> {
    let _ = v["data"]["user"].as_str();
    v["flag"] = Value::Bool(true);
    Some(true)
}

pub fn bad_chained_get_mut(v: &mut Value) -> Option<&mut Value> {
    v.get_mut("a")?.get_mut("b")
}

pub fn bad_chained_local_let(v: &Value) -> Option<&str> {
    let Some(data) = v.get("data") else {
        return None;
    };
    data.get("user")?.as_str()
}

pub fn bad_chained_if_let(v: &Value) -> Option<&str> {
    if let Some(data) = v.get("data") {
        return data.get("user").and_then(|u| u.as_str());
    }
    None
}

pub fn bad_pointer_nested(v: &Value) -> Option<&str> {
    v.pointer("/data/user")?.as_str()
}

pub fn bad_pointer_through_array(v: &Value) -> Option<&str> {
    v.pointer("/items/0/name")?.as_str()
}

pub fn bad_flat_three_index(v: &Value) -> (Option<&str>, Option<&str>, Option<&str>) {
    (v["id"].as_str(), v["name"].as_str(), v["email"].as_str())
}

pub fn bad_flat_three_get(v: &Value) -> (Option<&str>, Option<&str>, Option<&str>) {
    (
        v.get("id").and_then(|x| x.as_str()),
        v.get("name").and_then(|x| x.as_str()),
        v.get("email").and_then(|x| x.as_str()),
    )
}

pub fn ok_single_flat(v: &Value) -> Option<&str> {
    v["type"].as_str()
}

pub fn ok_two_flat(v: &Value) -> (Option<&str>, Option<&str>) {
    (v["type"].as_str(), v["id"].as_str())
}

pub fn ok_same_key_repeated(v: &Value) -> (Option<&str>, Option<&str>, Option<&str>) {
    (
        v["type"].as_str(),
        v["type"].as_str(),
        v.get("type").and_then(|x| x.as_str()),
    )
}

pub fn ok_single_pointer(v: &Value) -> Option<&str> {
    v.pointer("/type").and_then(|x| x.as_str())
}

pub fn ok_pointer_numeric_only(v: &Value) -> Option<&str> {
    v.pointer("/0/1").and_then(|x| x.as_str())
}

pub fn ok_dynamic_keys<'a>(
    v: &'a Value,
    k1: &str,
    k2: &str,
    k3: &str,
) -> (Option<&'a str>, Option<&'a Value>, Option<&'a Value>, Option<&'a Value>) {
    (
        v[k1][k2].as_str(),
        v.get(k1).and_then(|x| x.get(k2)),
        v.get(k3),
        v.pointer(k1),
    )
}

pub fn ok_writes_index_mut(v: &mut Value) {
    v["a"] = Value::Null;
    v["b"] = Value::Null;
    v["c"] = Value::Null;
    v["nested"]["key"] = Value::Bool(true);
}

pub fn ok_non_json_map(m: &HashMap<String, u32>) -> (Option<&u32>, Option<&u32>, Option<&u32>) {
    (m.get("a"), m.get("b"), m.get("c"))
}

pub fn ok_suppressed(v: &Value) -> Option<&str> {
    SUPPRESS_UNTYPED_JSON
    v["data"]["user"].as_str()
}

#[cfg(debug_assertions)]
pub fn ok_debug_only(v: &Value) -> Option<&str> {
    v["data"]["user"].as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_code_is_exempt() {
        let v = Value::Null;
        let _ = v["data"]["user"]["name"].as_str();
        let _ = (v["id"].as_str(), v["name"].as_str(), v["email"].as_str());
    }
}
"#;

/// The findings in `roots`, which must be of exactly these `rules` and worded well.
fn findings_that_say_why<const N: usize>(
    roots: [PathBuf; N],
    rules: &[&str],
) -> Vec<korsai::Diagnostic> {
    let found: Vec<_> = roots.into_iter().flat_map(diagnostics).collect();
    for diagnostic in &found {
        assert_finding_quality(diagnostic);
    }
    let reported: BTreeSet<_> = found
        .iter()
        .map(|diagnostic| diagnostic.lint.name())
        .collect();
    assert_eq!(reported, rules.iter().copied().collect());
    found
}

fn assert_finding_quality(diagnostic: &korsai::Diagnostic) {
    let name = diagnostic.lint.name();
    assert!(
        !diagnostic.evidence.is_empty(),
        "{name} {}: no evidence",
        diagnostic.key
    );
    // `-->` shows the location already; evidence does not repeat it.
    if let Some(at) = &diagnostic.location {
        let here = format!("{}:{}:{}", at.file, at.line, at.column);
        assert!(
            !diagnostic
                .evidence
                .iter()
                .any(|line| line.starts_with(&here)),
            "{name}: {:?}",
            diagnostic.evidence
        );
    }
    // The fix names the code involved, and the legit-if says how to keep it.
    assert!(diagnostic.fix.contains('`'), "{name}: {}", diagnostic.fix);
    assert!(
        diagnostic.legit_if.contains("; then "),
        "{name}: {}",
        diagnostic.legit_if
    );
}

#[test]
fn untyped_json_catches_chains_and_multi_key_extraction() {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"serde_json\", \"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    for pkg in ["serde_json", "app"] {
        fs::create_dir_all(root.join(pkg).join("src")).unwrap();
    }
    fs::write(
        root.join("serde_json/Cargo.toml"),
        "[package]\nname = \"serde_json\"\nversion = \"1.0.140\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("serde_json/src/lib.rs"), SERDE_JSON_STUB_SRC).unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nserde_json = { path = \"../serde_json\" }\n",
    )
    .unwrap();
    let app_src = UNTYPED_JSON_APP_SRC.replace(
        "SUPPRESS_UNTYPED_JSON",
        concat!(
            "// korsai",
            "-ignore[untyped-json]: dynamic webhook payload"
        ),
    );
    fs::write(root.join("app/src/lib.rs"), app_src).unwrap();
    fs::write(
        root.join("app/src/gen_code.rs"),
        "// @generated\nuse serde_json::Value;\npub fn generated_traversal(v: &Value) -> Option<&str> {\n    v[\"data\"][\"user\"][\"name\"].as_str()\n}\n",
    )
    .unwrap();

    let found = reports(root.clone(), "untyped-json");
    for diagnostic in &found {
        assert_finding_quality(diagnostic);
    }

    let by_key: std::collections::BTreeMap<String, korsai::Diagnostic> =
        found.into_iter().map(|d| (d.key.clone(), d)).collect();
    let keys: BTreeSet<String> = by_key.keys().cloned().collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "app::bad_chained_get_and_then".to_owned(),
            "app::bad_chained_get_mut".to_owned(),
            "app::bad_chained_get_try".to_owned(),
            "app::bad_chained_if_let".to_owned(),
            "app::bad_chained_index".to_owned(),
            "app::bad_chained_local_let".to_owned(),
            "app::bad_chained_match_binding".to_owned(),
            "app::bad_flat_three_get".to_owned(),
            "app::bad_flat_three_index".to_owned(),
            "app::bad_index_through_array".to_owned(),
            "app::bad_mut_local_read".to_owned(),
            "app::bad_pointer_nested".to_owned(),
            "app::bad_pointer_through_array".to_owned(),
        ])
    );
    assert!(
        by_key["app::bad_chained_get_and_then"]
            .message
            .contains("depth 3"),
        "expected depth 3 in message: {}",
        by_key["app::bad_chained_get_and_then"].message
    );
    assert!(
        by_key["app::bad_flat_three_index"]
            .message
            .contains("3 literal string keys"),
        "expected flat key count in message: {}",
        by_key["app::bad_flat_three_index"].message
    );

    // Architecture profile only: must not appear under `--profile slop`.
    let slop_cfg = Configuration {
        root,
        profiles: vec![korsai::Profile::Slop],
        ..Configuration::default()
    };
    let slop_report = korsai::check(&slop_cfg).unwrap();
    assert!(
        slop_report
            .diagnostics
            .iter()
            .all(|d| d.lint != korsai::Lint::UntypedJson),
        "untyped-json must not run under --profile slop"
    );
}

#[test]
fn blocking_in_async_ignores_trait_dispatch_inside_offload() {
    let root = workspace("clean", None);
    fs::write(
        root.join("src").join("lib.rs"),
        r#"pub trait Store {
    fn load(&self) -> std::io::Result<Vec<u8>>;
}

pub struct Disk;

impl Store for Disk {
    fn load(&self) -> std::io::Result<Vec<u8>> {
        std::fs::read("data.bin")
    }
}

pub async fn offloaded(disk: Disk) {
    let handle = std::thread::spawn(move || {
        let _ = disk.load();
    });
    drop(handle);
}

pub async fn inline(disk: Disk) -> std::io::Result<Vec<u8>> {
    disk.load()
}
"#,
    )
    .unwrap();
    let found: BTreeSet<String> = keys(root)
        .into_iter()
        .filter(|k| k.starts_with("blocking-in-async "))
        .collect();
    // A trait dispatch carries no offload flag, so `inline` is not followed either.
    assert!(
        !found.contains("blocking-in-async clean::offloaded"),
        "{found:?}"
    );
}

#[test]
fn fake_implementation_reads_only_the_comments_right_above_a_stub() {
    // `answer` sits under `const BASE: u32 = 40; /* .. */`: a code line, so the scan for the
    // comments above it stops there and the `TODO` in `retries` is not its marker.
    let found = reports(
        workspace("stub_trailing_block", None),
        "fake-implementation",
    );
    let keys: BTreeSet<&str> = found
        .iter()
        .map(|diagnostic| diagnostic.key.as_str())
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from(["stub_trailing_block::Answer::oracle"])
    );
    assert_eq!(
        report(&found, "stub_trailing_block::Answer::oracle").evidence,
        ["its comment calls it a placeholder: \"Placeholder until the oracle service exists.\""]
    );
}

#[test]
fn library_naming_itself_as_dev_dependency_keeps_production_findings() {
    let root = workspace("clean", None);
    fs::remove_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        r#"[package]
name = "solo"
version = "0.1.0"
edition = "2024"

[features]
testing = []

[dev-dependencies]
solo = { path = ".", features = ["testing"] }

[workspace]
"#,
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn first(values: &[u32]) -> u32 {\n    *values.first().unwrap()\n}\n",
    )
    .unwrap();

    let found: BTreeSet<String> = panic_reports(root).into_iter().map(|d| d.key).collect();
    assert_eq!(found, BTreeSet::from(["solo::first".to_owned()]));
}

#[test]
fn lock_patterns_skip_wildcards_and_rest() {
    let found = reports(workspace("lock_patterns", None), "panic-reachable-from-pub");
    let lock_analysis = |key: &str| {
        report(&found, key)
            .evidence
            .iter()
            .find(|line| line.starts_with("lock analysis"))
            .cloned()
            .unwrap_or_else(|| panic!("no lock analysis for {key}"))
    };
    for key in ["app::Skipped::bump", "app::Named::bump"] {
        let text = lock_analysis(key);
        assert!(
            text.contains("1 critical section; no section can panic"),
            "{key}: {text}"
        );
    }
    for key in ["app::Bound::bump", "app::BoundNamed::bump"] {
        let text = lock_analysis(key);
        assert!(
            text.contains("the lock is bound by a pattern"),
            "{key}: {text}"
        );
    }
}

/// A panic whose input is the same on every run is not reported when a function that is not a
/// `const fn` computes it (a test that runs the code once shows the failure), and is reported
/// with the fix to compute it in a constant when only `const fn`s do. Input that can differ
/// between runs (a parameter, the environment, a file, a local that changes, a call that is not
/// known to depend only on its arguments) is reported as before.
#[test]
fn panic_reachable_constant_input() {
    let found = reports(
        workspace("panic_reach_constant", None),
        "panic-reachable-from-pub",
    );
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "app::const_local",
            "app::const_split",
            "app::const_unwrap",
            "app::environment",
            "app::file",
            "app::interior_mutability",
            "app::mixed",
            "app::mutable_local",
            "app::not_modeled",
            "app::optional_constant",
            "app::parameter",
        ])
    );
    for diagnostic in &found {
        let constant = diagnostic.key.starts_with("app::const_");
        assert_eq!(
            diagnostic.fix.contains("const { .. }"),
            constant,
            "{}: {}",
            diagnostic.key,
            diagnostic.fix
        );
    }
}

/// The functions `panic-reachable-from-pub` reports in a one-file crate `name` with `src`.
fn panic_reach_keys_of(name: &str, src: &str) -> BTreeSet<String> {
    panic_reach_keys_in("2024", name, src)
}

/// [`panic_reach_keys_of`] for a crate of the given edition.
fn panic_reach_keys_in(edition: &str, name: &str, src: &str) -> BTreeSet<String> {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[workspace]\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), src).unwrap();
    panic_reports(root).into_iter().map(|d| d.key).collect()
}

const TRAIT_CONSTANTS_SRC: &str = "
pub trait Sized4 {
    const N: usize = 4;
}
pub trait Unsized {
    const N: usize;
}
pub struct Zero;
impl Sized4 for Zero {
    const N: usize = 0;
}
pub struct Four;
impl Sized4 for Four {}
pub struct Two;
impl Sized4 for Two {
    const N: usize = 2;
}

pub fn bad_generic_default<T: Sized4>(v: &[u8]) -> usize {
    v.chunks(T::N).count()
}

pub fn bad_generic_without_default<T: Unsized>(v: &[u8]) -> usize {
    v.chunks(T::N).count()
}

pub fn bad_overridden_zero(v: &[u8]) -> usize {
    v.chunks(Zero::N).count()
}

pub fn good_inherited_default(v: &[u8]) -> usize {
    v.chunks(Four::N).count()
}

pub fn good_overridden(v: &[u8]) -> usize {
    v.chunks(<Two as Sized4>::N).count()
}

pub fn good_free_constant(v: &[u8]) -> usize {
    const K: usize = 3;
    v.chunks(K).count()
}
";

/// A constant of a trait has the value of the implementation the call site picks, not the
/// default of the trait, and one without a default (`T::N`) is not evaluated at all.
#[test]
fn panic_reachable_trait_constants_follow_the_implementation() {
    assert_eq!(
        panic_reach_keys_of("trait_constants", TRAIT_CONSTANTS_SRC),
        BTreeSet::from([
            "trait_constants::bad_generic_default".to_owned(),
            "trait_constants::bad_generic_without_default".to_owned(),
            "trait_constants::bad_overridden_zero".to_owned(),
        ])
    );
}

const RANGE_CALLS_SRC: &str = "
use std::ops::RangeInclusive;

fn backwards(high: usize, low: usize) -> RangeInclusive<usize> {
    low..=high
}

pub fn bad_range_from_call(bytes: [u8; 8]) -> usize {
    bytes[backwards(1, 3)].len()
}

pub fn good_range_literal(bytes: [u8; 8]) -> usize {
    bytes[1..=3].len()
}

pub fn good_range_new(bytes: [u8; 8]) -> usize {
    bytes[RangeInclusive::new(1, 3)].len()
}
";

/// Only `a..=b` (`RangeInclusive::new(a, b)`) has the ends it is called with: another function
/// that returns a `RangeInclusive` can build it from its arguments in any order.
#[test]
fn panic_reachable_reads_only_range_literals() {
    assert_eq!(
        panic_reach_keys_of("range_calls", RANGE_CALLS_SRC),
        BTreeSet::from(["range_calls::bad_range_from_call".to_owned()])
    );
}

const STALE_LOCALS_SRC: &str = "
pub fn bad_length_read_before_truncate(v: &mut Vec<u8>) -> usize {
    let n = v.len();
    v.truncate(1);
    v[..n].len()
}

pub fn bad_length_read_before_clear(v: &mut Vec<u8>, i: usize) -> u8 {
    let n = v.len();
    v.clear();
    if i < n { v[i] } else { 0 }
}

pub fn bad_index_copied_before_change(v: &[u8], mut i: usize) -> u8 {
    let j = i;
    i += 5;
    if j < v.len() { v[i] } else { 0 }
}

pub fn good_length_local(v: &[u8], i: usize) -> u8 {
    let n = v.len();
    if i < n { v[i] } else { 0 }
}

pub fn good_length_local_loop(v: &[u8]) -> u32 {
    let n = v.len();
    let mut sum = 0;
    for i in 0..n {
        sum += u32::from(v[i]);
    }
    sum
}

pub fn good_length_local_prefix(v: &mut Vec<u8>) -> usize {
    let n = v.len();
    v[0..0].len() + v[..n].len()
}
";

/// A local bound to `v.len()` or to another variable holds the value from when the `let` ran:
/// a change to the place between the `let` and the read leaves the local behind.
#[test]
fn panic_reachable_locals_hold_the_value_of_their_let() {
    assert_eq!(
        panic_reach_keys_of("stale_locals", STALE_LOCALS_SRC),
        BTreeSet::from([
            "stale_locals::bad_index_copied_before_change".to_owned(),
            "stale_locals::bad_length_read_before_clear".to_owned(),
            "stale_locals::bad_length_read_before_truncate".to_owned(),
        ])
    );
}

const SATURATING_SRC: &str = "
pub fn bad_saturated_index(v: &[u8], i: usize) -> u8 {
    if i <= v.len() { v[i.saturating_sub(1)] } else { 0 }
}

pub fn bad_saturated_index_plus_one(v: &[u8], i: usize) -> u8 {
    if i < v.len() { v[i.saturating_sub(1) + 1] } else { 0 }
}

pub fn bad_saturated_remove(v: &mut Vec<u8>, i: usize) -> u8 {
    if i <= v.len() { v.remove(i.saturating_sub(1)) } else { 0 }
}

pub fn bad_at_most_saturated_length(v: &[u8], i: usize) -> u8 {
    if i <= v.len().saturating_sub(1) { v[i] } else { 0 }
}

pub fn bad_inclusive_loop_to_saturated_length(v: &[u8]) -> u32 {
    let mut sum = 0;
    for i in 0..=v.len().saturating_sub(1) {
        sum += u32::from(v[i]);
    }
    sum
}

pub fn good_below_saturated_length(v: &[u8], i: usize) -> u8 {
    if i < v.len().saturating_sub(1) { v[i + 1] } else { 0 }
}

pub fn good_above_saturated_length(v: &[u8], i: usize) -> u8 {
    if v.len().saturating_sub(2) > i { v[i + 2] } else { 0 }
}

pub fn good_loop_to_saturated_length(v: &[u8]) -> u32 {
    let mut sum = 0;
    for i in 0..v.len().saturating_sub(1) {
        sum += u32::from(v[i + 1]);
    }
    sum
}
";

/// `x.saturating_sub(k)` is `x - k` only where that does not go below zero: it bounds a value
/// that is strictly below it, but as an index or a bound that the value may reach it can be
/// zero on an empty sequence.
#[test]
fn panic_reachable_saturating_sub_bounds_only_from_above() {
    assert_eq!(
        panic_reach_keys_of("saturating", SATURATING_SRC),
        BTreeSet::from([
            "saturating::bad_at_most_saturated_length".to_owned(),
            "saturating::bad_inclusive_loop_to_saturated_length".to_owned(),
            "saturating::bad_saturated_index".to_owned(),
            "saturating::bad_saturated_index_plus_one".to_owned(),
            "saturating::bad_saturated_remove".to_owned(),
        ])
    );
}

const CONST_TABLES_SRC: &str = r#"
type DirCheck = fn(&str) -> bool;

const PATTERNS: &[(&str, Option<DirCheck>)] = &[
    ("skills", Some(|dir| dir.len() > 15 && dir[..15].eq_ignore_ascii_case(".claude/skills/"))),
    ("any", None),
];

fn skills_prefix(dir: &str) -> bool {
    dir.len() > 15 && dir[..15].eq_ignore_ascii_case(".claude/skills/")
}

const NAMED: &[(&str, Option<DirCheck>)] = &[("skills", Some(skills_prefix))];

pub fn count(dir: &str) -> usize {
    PATTERNS.iter().filter(|(_, check)| check.is_none_or(|check| check(dir))).count()
}

pub fn count_named(dir: &str) -> usize {
    NAMED.iter().filter(|(_, check)| check.is_none_or(|check| check(dir))).count()
}

const fn first(values: &[u32]) -> u32 {
    values[0]
}

const FIRST: u32 = first(&[1, 2]);

pub fn first_plus(value: u32) -> u32 {
    FIRST + value
}

static NAMES: std::sync::LazyLock<Vec<String>> =
    std::sync::LazyLock::new(|| vec![std::env::var("HOME").unwrap()]);

pub fn names() -> usize {
    NAMES.len()
}
"#;

/// A function or closure that a `const` table holds runs where a function that reads the table
/// calls it. A `const fn` that a `const` calls runs while compiling, and the closure of a
/// `LazyLock` once, so neither is reported.
#[test]
fn panic_reachable_through_const_tables() {
    assert_eq!(
        panic_reach_keys_of("tables", CONST_TABLES_SRC),
        BTreeSet::from([
            "tables::PATTERNS".to_owned(),
            "tables::skills_prefix".to_owned()
        ])
    );
}

const LOOKUPS_SRC: &str = r#"
use std::collections::HashMap;

pub struct Cursors {
    list: Vec<u32>,
}

impl Cursors {
    pub fn primary(&self) -> u32 {
        *self.list.last().expect("an editor has a cursor")
    }
}

pub fn untitled(taken: &[String]) -> String {
    (1..)
        .map(|n| format!("Untitled-{n}"))
        .find(|name| !taken.contains(name))
        .expect("a free name")
}

const COLORS: &[(&str, u32)] = &[("run", 1), ("stop", 2)];

pub fn color(icon: &str) -> u32 {
    COLORS
        .iter()
        .find(|(name, _)| *name == icon)
        .expect("every icon has a color")
        .1
}

const LEVELS: &[(&str, u8)] = &[("info", 1), ("debug", 2)];

pub fn info_level() -> u8 {
    LEVELS.iter().find(|(name, _)| *name == "info").expect("info is a level").1
}

pub fn heads(heads: &[u32], count: usize) -> Vec<u32> {
    let mut moved = heads.iter();
    (0..count).map(|_| *moved.next().expect("one head per cursor")).collect()
}

pub fn carriage_return(text: &[u8]) -> usize {
    text.iter().position(|byte| *byte == b'\r').expect("checked by the loop")
}

pub struct Docs {
    open: HashMap<u32, String>,
}

impl Docs {
    pub fn reopen(&mut self, id: u32) -> &mut String {
        self.open.insert(id, String::new());
        self.open.get_mut(&id).expect("just opened")
    }

    pub fn title(&self, id: u32) -> &str {
        self.open.get(&id).expect("an open document")
    }

    pub fn newest(&self) -> u32 {
        *self.open.keys().filter(|id| **id > 0).max().expect("a document")
    }
}

pub fn section(key: &str) -> &str {
    key.split('.').next().unwrap()
}
"#;

const LOOKUPS_BIN_SRC: &str = r#"
use std::collections::HashMap;

fn main() {
    let panes: HashMap<&str, u32> = HashMap::from([("explorer", 1)]);
    let id = std::env::args().nth(1).unwrap_or_default();
    println!("{}", panes.get(id.as_str()).expect("a container is laid out before use"));
}
"#;

/// `allow = ["expect"]` accepts an `expect` with a reason on a lookup too, whichever rule reports
/// it; an `unwrap` and an empty reason stay.
#[test]
fn allowed_expects_are_accepted_on_lookups() {
    let root = workspace("suppress", None);
    fs::remove_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "use std::collections::HashMap;\n\npub fn expected(map: &HashMap<u32, u32>) -> u32 {\n    *map.get(&1).expect(\"registered\")\n}\n\npub fn empty(map: &HashMap<u32, u32>) -> u32 {\n    *map.get(&1).expect(\"\")\n}\n\npub fn unwrapped(map: &HashMap<u32, u32>) -> u32 {\n    *map.get(&1).unwrap()\n}\n",
    )
    .unwrap();
    let manifest =
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";
    let run_with = |allow: &str| {
        fs::write(
            root.join("Cargo.toml"),
            format!(
                "{manifest}\n[workspace.metadata.korsai.rules.panic-reachable-from-pub]\nallow = [{allow}]\n"
            ),
        )
        .unwrap();
        keys(root.clone())
    };
    let lookups = |names: &[&str]| -> BTreeSet<String> {
        names
            .iter()
            .map(|name| format!("unwrap-on-lookup app::{name}"))
            .collect()
    };
    assert_eq!(run_with(""), lookups(&["empty", "expected", "unwrapped"]));
    assert_eq!(
        run_with("\"panic\""),
        lookups(&["empty", "expected", "unwrapped"])
    );
    assert_eq!(run_with("\"expect\""), lookups(&["empty", "unwrapped"]));
}

/// An `unwrap` or an `expect` on a lookup in a collection is an `unwrap-on-lookup` finding with
/// the fix for the shape of that lookup, in a binary and in a library function that no public
/// one reaches as well; `panic-reachable-from-pub` leaves it to that rule unless it runs alone.
/// A search of a constant table for a constant row gets the fix to let the compiler find it;
/// the first item of `split` always exists, so it is no panic.
fn lookups_workspace() -> PathBuf {
    let root = workspace("prec_clock", None);
    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"lookups\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!(
            "{LOOKUPS_SRC}\nfn unreached(names: &[u32]) -> u32 {{ *names.first().unwrap() }}\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/main.rs"), LOOKUPS_BIN_SRC).unwrap();
    root
}

#[test]
fn unwrap_on_lookup_gets_a_fix_for_its_shape() {
    let all = diagnostics(lookups_workspace());
    let found: Vec<korsai::Diagnostic> = all
        .iter()
        .filter(|d| d.lint == korsai::Lint::UnwrapOnLookup)
        .cloned()
        .collect();
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert!(!keys.contains("lookups::section"), "{keys:?}");
    let reachable: BTreeSet<&str> = all
        .iter()
        .filter(|d| d.lint == korsai::Lint::PanicReachableFromPub)
        .map(|d| d.key.as_str())
        .collect();
    assert_eq!(reachable, BTreeSet::from(["lookups::heads"]));
    for (key, evidence, fix) in [
        (
            "lookups::Cursors::primary",
            "`slice::last` finds the collection empty",
            "NonEmpty",
        ),
        (
            "lookups::untitled",
            "range without an end",
            "`loop` that counts and `break`s",
        ),
        (
            "lookups::color",
            "finds no row of the table",
            "make the key an enum",
        ),
        (
            "lookups::info_level",
            "finds no row of the table",
            "give the row its own `const`",
        ),
        (
            "lookups::carriage_return",
            "`Iterator::position` finds nothing",
            "instead of searching again",
        ),
        (
            "lookups::Docs::reopen",
            "`HashMap::get_mut` finds nothing for the key",
            "entry(key).or_insert(..)",
        ),
        (
            "lookups::Docs::title",
            "`HashMap::get` finds nothing for the key",
            "other code puts this key in",
        ),
        (
            "lookups::Docs::newest",
            "`Iterator::max` finds nothing",
            "instead of searching again",
        ),
        (
            "lookups::unreached",
            "`slice::first` finds the collection empty",
            "NonEmpty",
        ),
        (
            "lookups::main",
            "`HashMap::get` finds nothing for the key",
            "other code puts this key in",
        ),
    ] {
        let diagnostic = report(&found, key);
        assert!(
            diagnostic
                .evidence
                .iter()
                .any(|line| line.contains(evidence)),
            "{key}: {:?}",
            diagnostic.evidence
        );
        assert!(diagnostic.fix.contains(fix), "{key}: {}", diagnostic.fix);
    }
    assert!(
        report(&found, "lookups::Cursors::primary")
            .evidence
            .contains(&"`lookups::Cursors::primary` is public API".to_owned())
    );
    assert_eq!(found.len(), 10, "{keys:?}");
    // `next` on an iterator the code keeps is a step of a walk, not the end of a collection.
    let walk = all
        .iter()
        .find(|d| d.lint == korsai::Lint::PanicReachableFromPub && d.key == "lookups::heads")
        .unwrap();
    assert!(walk.fix.contains("let a type carry"), "{}", walk.fix);
}

/// Alone, `panic-reachable-from-pub` reports the lookups that the public API reaches, with the
/// fix for their shape.
#[test]
fn panic_reachable_reports_lookups_when_it_runs_alone() {
    let alone = run(&Configuration {
        root: lookups_workspace(),
        only: vec![korsai::Lint::PanicReachableFromPub],
        ..Configuration::default()
    })
    .unwrap();
    let reached: BTreeSet<&str> = alone.iter().map(|d| d.key.as_str()).collect();
    assert!(reached.contains("lookups::Docs::reopen"), "{reached:?}");
    assert!(!reached.contains("lookups::unreached"), "{reached:?}");
    assert!(
        report(&alone, "lookups::Docs::reopen")
            .fix
            .contains("entry(key).or_insert(..)")
    );
}

const ARITHMETIC_BOUNDS_SRC: &str = "
pub struct Buffer {
    bytes: Vec<u8>,
}

impl Buffer {
    pub fn good_field_half(&self) -> &[u8] {
        &self.bytes[..self.bytes.len() / 2]
    }
}

pub fn good_first_half(s: &[u8]) -> &[u8] {
    &s[..s.len() / 2]
}

pub fn good_second_half(s: &[u8]) -> &[u8] {
    &s[s.len() / 2..]
}

pub fn good_even_tail(x: &[u8]) -> &[u8] {
    &x[x.len() % 2..]
}

pub fn good_capped(s: &[u8]) -> &[u8] {
    &s[..s.len().min(100)]
}

pub fn good_capped_reversed(s: &[u8]) -> &[u8] {
    &s[..100.min(s.len())]
}

pub fn good_last_few(s: &[u8]) -> &[u8] {
    &s[s.len().saturating_sub(4)..]
}

pub fn good_whole(s: &[u8]) -> usize {
    s[..s.len()].len() + s[s.len()..].len()
}

pub fn good_array(a: &mut [u8; 32], b: &[u8; 8]) -> u8 {
    a[..8].copy_from_slice(b);
    a[0..8][3] + a[31]
}

pub fn bad_middle(v: &[u8]) -> u8 {
    v[v.len() / 2]
}

pub fn bad_past_half(v: &[u8]) -> &[u8] {
    &v[..v.len() / 2 + 1]
}

pub fn bad_other_length<'a>(v: &'a [u8], w: &[u8]) -> &'a [u8] {
    &v[..w.len() / 2]
}

pub fn bad_wrapped(v: &[u8], i: usize) -> u8 {
    v[i % v.len()]
}

pub fn bad_text_prefix(s: &str) -> &str {
    &s[0..8]
}

pub fn bad_text_capped(s: &str) -> &str {
    &s[..s.len().min(100)]
}

pub fn bad_text_half(s: &str) -> &str {
    &s[..s.len() / 2]
}

pub fn bad_checked_by_caller(v: &[u8]) -> u8 {
    if v.is_empty() {
        return 0;
    }
    bad_first(v)
}

fn bad_first(v: &[u8]) -> u8 {
    v[0]
}
";

/// `x / n` and `x % n` with a constant `n >= 1` are at most `x`, so a bound made of the
/// length of the same place this way stays in bounds. An index needs a value below the
/// length, `i % v.len()` panics on an empty `v`, a cut of a `str` must also fall between
/// characters, and a check in another function proves nothing.
#[test]
fn panic_reachable_bounds_from_arithmetic_on_the_length() {
    assert_eq!(
        panic_reach_keys_of("arithmetic", ARITHMETIC_BOUNDS_SRC),
        BTreeSet::from([
            "arithmetic::bad_first".to_owned(),
            "arithmetic::bad_middle".to_owned(),
            "arithmetic::bad_other_length".to_owned(),
            "arithmetic::bad_past_half".to_owned(),
            "arithmetic::bad_text_capped".to_owned(),
            "arithmetic::bad_text_half".to_owned(),
            "arithmetic::bad_text_prefix".to_owned(),
            "arithmetic::bad_wrapped".to_owned(),
        ])
    );
}

const UNINHABITED_SRC: &str = r#"
use std::convert::Infallible;
use std::marker::PhantomData;

#[derive(Debug)]
pub enum Never {}

pub enum Call<T> {
    Run(u32),
    Pair(u32, u32),
    __Ignore(PhantomData<T>, Never),
}

pub struct Wrapped {
    pub never: Never,
}

pub enum Holder {
    Some(u32),
    Wrapped(Wrapped),
}

pub fn good_ignored_arm<T>(call: &Call<T>) -> u32 {
    match call {
        Call::Run(n) => *n,
        Call::Pair(a, b) => a + b,
        Call::__Ignore(_, _) => unreachable!("`__Ignore` can never be constructed"),
    }
}

pub fn good_bound_never<T>(call: Call<T>) -> u32 {
    match call {
        Call::Run(n) | Call::Pair(n, _) => n,
        Call::__Ignore(_, never) => match never {},
    }
}

pub fn good_never_in_struct(holder: &Holder) -> u32 {
    match holder {
        Holder::Some(n) => *n,
        Holder::Wrapped(Wrapped { never: _ }) => panic!("no `Never` exists"),
    }
}

pub fn good_infallible_expect(text: &str) -> String {
    let parsed: Result<String, Infallible> = text.parse();
    parsed.expect("`Infallible` can not be constructed; qed")
}

pub fn good_never_unwrap(n: u32) -> u32 {
    Ok::<u32, Never>(n + 1).unwrap()
}

pub fn bad_or_with_live_arm<T>(call: &Call<T>) -> u32 {
    match call {
        Call::Run(n) => *n,
        Call::Pair(..) | Call::__Ignore(..) => unreachable!("`Pair` is live"),
    }
}

pub fn bad_live_arm<T>(call: &Call<T>) -> u32 {
    match call {
        Call::Run(n) => *n,
        _ => unreachable!("`Pair` is live"),
    }
}

pub fn bad_fallible_expect(text: &str) -> u32 {
    text.parse::<u32>().expect("a number")
}

pub fn bad_never_unwrap_err(n: u32) -> Never {
    Ok::<u32, Never>(n).unwrap_err()
}
"#;

/// An arm whose pattern needs a value of an uninhabited type never runs, and an `unwrap` of a
/// `Result` with an uninhabited error never fails: `__Ignore(_, Never)` arms and
/// `Ok::<_, Never>(..).expect(..)`.
#[test]
fn panic_reachable_skips_uninhabited_arms_and_errors() {
    assert_eq!(
        panic_reach_keys_of("uninhabited", UNINHABITED_SRC),
        BTreeSet::from([
            "uninhabited::bad_fallible_expect".to_owned(),
            "uninhabited::bad_live_arm".to_owned(),
            "uninhabited::bad_never_unwrap_err".to_owned(),
            "uninhabited::bad_or_with_live_arm".to_owned(),
        ])
    );
}

const PANIC_HOOK_SRC: &str = r#"
use std::panic;

pub fn good_set_hook() {
    std::panic::set_hook(Box::new(|info| eprintln!("{}", info)));
}

pub fn good_in_closure(quiet: bool) {
    let install = move || {
        if quiet {
            panic::set_hook(Box::new(|_| {}));
        }
    };
    install();
}

pub async fn good_in_async() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| previous(info)));
}

pub fn good_catch(run: fn()) -> bool {
    !std::thread::panicking() && panic::catch_unwind(run).is_ok()
}

pub fn bad_after_hook(code: u32) {
    panic::set_hook(Box::new(|_| {}));
    if code > 3 {
        panic!("code {}", code);
    }
}

pub fn bad_empty(code: u32) {
    if code > 3 {
        panic!();
    }
}

pub fn bad_literal(code: u32) {
    if code > 3 {
        panic!("too large");
    }
}

pub fn bad_panic_any(code: u32) {
    if code > 3 {
        panic::panic_any(code);
    }
}

pub fn bad_assert(code: u32) {
    assert!(code > 3);
}

pub fn bad_assert_message(code: u32) {
    assert!(code > 3, "code {}", code);
}

pub fn bad_assert_eq(code: u32) {
    assert_eq!(code, 3);
}

pub fn bad_assert_ne(code: u32) {
    assert_ne!(code, 3, "code");
}

pub fn bad_unreachable(code: u32) {
    if code > 3 {
        unreachable!();
    }
}

pub fn bad_unreachable_message(code: u32) {
    if code > 3 {
        unreachable!("code {}", code);
    }
}

pub fn bad_todo(code: u32) {
    if code > 3 {
        todo!();
    }
}

pub fn bad_unimplemented(code: u32) {
    if code > 3 {
        unimplemented!("code {}", code);
    }
}
"#;

/// `std` defines `set_hook` and `take_hook` in the module of the functions that `panic!`
/// expands to, and they return: only what never returns is a panic, in every edition.
#[test]
fn panic_reachable_tells_panic_hooks_from_panics() {
    // Before 2021, `panic!` takes any value and calls another function of `std`.
    let payload =
        "\npub fn bad_payload(code: u32) {\n    if code > 3 {\n        panic!(code);\n    }\n}\n";
    for (edition, extra) in [("2018", payload), ("2021", ""), ("2024", "")] {
        let src = format!("{PANIC_HOOK_SRC}{extra}");
        let bad: BTreeSet<String> = src
            .lines()
            .filter_map(|line| line.strip_prefix("pub fn bad_")?.split_once('('))
            .map(|(name, _)| format!("hooks::bad_{name}"))
            .collect();
        assert_eq!(
            panic_reach_keys_in(edition, "hooks", &src),
            bad,
            "edition {edition}"
        );
    }
}

/// Code that a workspace proc macro writes is reported once, at the macro; code a macro is
/// given and writes into one impl per type is reported once, at the place it is written; the
/// panics of the proc macro itself are compile errors of its users, not reported.
#[test]
fn panic_reachable_reports_expanded_code_once() {
    let root = workspace("panic_reach_expanded", None);
    // A remapped working directory leaves no local path in the metadata of the macro crate.
    let remapped = workspace("panic_reach_expanded", None);
    fs::create_dir_all(remapped.join(".cargo")).unwrap();
    fs::write(
        remapped.join(".cargo/config.toml"),
        format!(
            "[build]\nrustflags = ['--remap-path-prefix={}=/remapped']\n",
            korsai::wire::canonicalize(&remapped).unwrap().display()
        ),
    )
    .unwrap();
    for root in [root, remapped] {
        panic_reachable_reports_expanded_code_once_in(root);
    }
}

fn panic_reachable_reports_expanded_code_once_in(root: PathBuf) {
    let found = reports(root, "panic-reachable-from-pub");
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "#[codegen::with_index]",
            "app::<A as Pick>::pick",
            "app::Third::by_hand",
            "app::own",
        ])
    );
    let generated = report(&found, "#[codegen::with_index]");
    assert!(
        generated.message.contains("into 3 functions"),
        "{}",
        generated.message
    );
    assert_eq!(
        generated.location.as_ref().map(|at| at.file.as_str()),
        Some("codegen/src/lib.rs")
    );
    let copied = report(&found, "app::<A as Pick>::pick");
    assert_eq!(
        copied.evidence,
        [
            "`indexing` panics when the index is out of bounds or the key is missing",
            "this code is written once and compiled into 3 functions that the public API reaches; this finding stands for all of them",
        ]
    );
}

/// Items a proc macro writes with the span of a token of its input look written by hand at
/// that token, or at the user's function they wrap. The dead-code, visibility and re-export
/// rules leave them out, while what they use stays used; a panic in them is reported once, at
/// the macro. The items the macro passes through are still the user's.
#[test]
fn proc_macro_written_items_are_not_the_users() {
    check(&[case(
        "macro_respanned",
        None,
        &[
            "panic-reachable-from-pub #[codegen::component]",
            "panic-reachable-from-pub app::store::Store::total",
            "pub-without-workspace-user app::store::Store",
            "pub-without-workspace-user app::store::helper",
            "shim-reexport app::store::Plain",
            "unwired-code app::store::forgotten",
        ],
    )]);
}

/// A `Result` whose error type has no values drops nothing; an intent comment may span the
/// block of `//` lines right above the discard.
#[test]
fn discards_of_uninhabited_errors_and_explained_blocks() {
    check(&[case(
        "swallow_explained",
        None,
        &[
            "error-source-erasure swallow_explained::read_as_text std::fs::read_to_string",
            "log-and-swallow swallow_explained::write_logged std::fs::write",
            "silent-error swallow_explained::explained_above_a_blank_line",
            "silent-error swallow_explained::described_without_a_reason",
            "silent-error swallow_explained::explained_above_other_code",
            "silent-error swallow_explained::write_dropped",
        ],
    )]);
}

/// A `[lib]` target with `harness = false` is compiled by Cargo with `--cfg test` instead of
/// `--test`. The driver recognizes it as a test build, so `#[cfg(test)]` items and calls count
/// as test-only rather than production.
#[test]
fn lib_harness_false_treats_cfg_test_as_test_build() {
    let root = workspace("clean", None);
    let src = root.join("src");
    for entry in fs::read_dir(&src).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            fs::remove_dir_all(entry.path()).unwrap();
        } else {
            fs::remove_file(entry.path()).unwrap();
        }
    }
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"clean\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nharness = false\n\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        src.join("lib.rs"),
        r#"pub fn wired() -> u32 {
    helper()
}

fn helper() -> u32 {
    1
}

fn only_tested() -> u32 {
    2
}

#[cfg(test)]
fn main() {
    tests::run();
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn run() {
        let _ = only_tested();
        let _ = std::fs::read_to_string("ignored");
    }
}
"#,
    )
    .unwrap();
    assert_eq!(
        keys(root),
        BTreeSet::from(["unwired-code clean::only_tested".to_owned()])
    );
}

// === Audit Batch 1 ===

#[test]
fn audit_b1_fp1_publishable_self_dev_dep_features() {
    // Publishable registry libraries that enable their own features via `[dev-dependencies]`
    // must not be flagged for `test-only-api` (feature gate), while `#[cfg(test)]` cross-module
    // leaks and unpublished internal libraries with dev-only features are still caught.
    check(&[case(
        "audit_b1_fp1_self_dev_dep",
        None,
        &[
            "test-only-api intern::reset_for_test",
            "test-only-api publib::inner::leaked_cfg_test",
        ],
    )]);
}

#[test]
fn audit_b1_fp2_unwired_allow_impl_header_and_gated_bin() {
    // (a) `#[allow(dead_code)]` on exported API of a publishable lib is exempt, while private
    //     `#[allow(dead_code)]` items are still flagged.
    // (b) Type aliases and `where`-clause types referenced in live `impl` headers stay live,
    //     inherent methods on live types are still judged, and dead `impl` headers stay dead.
    // (c) Packages declaring a `[[bin]]` with `required-features` whose binary was not compiled
    //     treat exported library items as roots, while truly dead private items are still caught.
    check(&[case(
        "audit_b1_fp2_unwired",
        None,
        &[
            "unwired-code app::DeadAlias",
            "unwired-code app::DeadBox",
            "unwired-code app::DeadBox::dead_method",
            "unwired-code app::DeadTag",
            "unwired-code app::LiveBox::unused_inherent",
            "unwired-code gated_tool::truly_dead",
            "unwired-code publib::private_allowed",
        ],
    )]);
}

#[test]
fn audit_b1_fn1_registry_packages_and_library_only_fallback() {
    // In a workspace containing a binary, libraries omitting both `publish = false` and
    // crates.io metadata (`description`/`license`) are analyzed across all 5 rules, while
    // registry-ready libraries stay exempt.
    let found = diagnostics(workspace("audit_b1_fn1_mixed", None));
    let actual: BTreeSet<String> = found
        .iter()
        .map(|d| format!("{} {}", d.lint.name(), d.key))
        .collect();
    let expected: BTreeSet<String> = [
        "pub-without-workspace-user internal::only_internal",
        "single-impl-trait internal::BoundTrait",
        "single-impl-trait internal::OnlyOne",
        "single-instantiation-generic internal::SingleGen<T>",
        "unwired-code internal::dead_exported",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(actual, expected);

    // Verify `pub-without-workspace-user` evidence accurately cites missing crates.io metadata
    // instead of falsely claiming `publish = false`.
    let vis = report(&found, "internal::only_internal");
    assert!(
        vis.evidence
            .iter()
            .any(|e| e.contains("description") && e.contains("license")),
        "expected crates.io metadata evidence, got: {:?}",
        vis.evidence
    );
    assert!(
        !vis.evidence.iter().any(|e| e.contains("publish = false")),
        "must not falsely claim `publish = false`: {:?}",
        vis.evidence
    );

    // Pure library workspaces with zero `[[bin]]` targets fall back conservatively to
    // `publishable_packages`, producing no findings on exported API.
    check(&[case("audit_b1_fn1_lib_only", None, &[])]);
}

#[test]
fn audit_b1_fp4_dependency_for_one_item_coupling_and_macro_refs() {
    // Only `dep_clean` is self-contained and genuinely movable:
    // - `dep_in::shared` is referenced by `dep_in::other_consumer` inside `dep_in` (inbound).
    // - `dep_out::entry` references `dep_out::PRIVATE_BASE` inside `dep_out` (outbound).
    // - `dep_macro` has both `init` (indexed) and `EnvFlags::ENABLED` (unindexed macro item).
    check(&[case(
        "audit_b1_fp4_deps",
        None,
        &["dependency-for-one-item app -> dep_clean"],
    )]);
}

// === Audit Batch 2 ===

#[test]
fn audit_batch_2_error_source_erasure_precision() {
    let found = reports(
        workspace("audit2_source_erasure", None),
        "error-source-erasure",
    );
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "audit2_source_erasure::pos_constructed_variant_has_source std::fs::read_to_string",
            "audit2_source_erasure::pos_dyn_error_catch_all std::fs::read_to_string",
            "audit2_source_erasure::pos_io_new_other_bare str::parse",
            "audit2_source_erasure::pos_io_other_bare str::parse",
            "audit2_source_erasure::pos_io_other_bare_format str::parse",
        ])
    );
}

#[test]
fn audit_batch_2_silent_error_fp_and_fn_fixes() {
    let found = reports(workspace("audit2_silent_error", None), "silent-error");
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "app::pos_err_arm_returns_ok_not_propagating",
            "app::pos_group_broken_by_blank_line",
            "app::pos_let_ok_else_bare_return",
            "app::pos_let_ok_else_continue",
            "app::pos_let_ok_else_return_empty",
            "app::pos_let_ok_else_return_ok",
            "app::pos_match_bare_return",
            "app::pos_match_expr_default",
            "app::pos_match_expr_vec_new",
            "app::pos_non_unit_recv_discarded",
            "app::pos_returns_err_after_intervening_ok",
            "app::pos_trailing_catchall_after_fallback_err",
            "app::pos_unwrap_or_else_return_value",
            "app::pos_write_file_ok",
            "app::pos_writeln_file_discarded",
        ])
    );
}

#[test]
fn audit_batch_2_stringly_matched_error_params_and_helpers() {
    let found = reports(
        workspace("audit2_stringly_matched", None),
        "stringly-matched-error",
    );
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "audit2_stringly_matched::AppError",
            "audit2_stringly_matched::BoxedErr",
            "audit2_stringly_matched::SharedErr",
            "audit2_stringly_matched::fetch",
            "audit2_stringly_matched::fetch_two",
        ])
    );
}

#[test]
fn audit_batch_2_stringly_error_from_str_and_try_from() {
    let found = reports(workspace("audit2_stringly_error", None), "stringly-error");
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "audit2_stringly_error::<PublicCode as TryFrom<u32>>::try_from",
            "audit2_stringly_error::<PublicCow as FromStr>::from_str",
            "audit2_stringly_error::<PublicId as FromStr>::from_str",
        ])
    );
}

#[test]
fn audit_batch_2_log_and_swallow_benign_output_main_effect() {
    let found = reports(workspace("audit2_log_swallow", None), "log-and-swallow");
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "audit2_log_swallow::pos_followed_by_fmt_write std::fs::read_to_string",
            "audit2_log_swallow::pos_followed_by_stderr_write_all std::fs::remove_file",
            "audit2_log_swallow::pos_followed_by_stdout_writeln std::fs::write",
        ])
    );
}

// === Audit Batch 3 ===

fn scratch_workspace(tag: &str) -> PathBuf {
    scratch(&format!("audit-b3-{tag}"))
}

fn write_ws_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

const RAYON_CORE_STUB_SRC: &str = "
pub mod spawn {
    pub fn spawn<F: FnOnce() + Send + 'static>(f: F) { f(); }
    pub fn spawn_fifo<F: FnOnce() + Send + 'static>(f: F) { f(); }
}

pub mod broadcast {
    pub struct BroadcastContext;
    pub fn spawn_broadcast<F: Fn(BroadcastContext) + Send + Sync + 'static>(f: F) {
        f(BroadcastContext);
    }
}

pub mod thread_pool {
    use super::broadcast::BroadcastContext;

    pub struct ThreadPool;

    impl ThreadPool {
        pub fn spawn<F: FnOnce() + Send + 'static>(&self, f: F) { f(); }
        pub fn spawn_fifo<F: FnOnce() + Send + 'static>(&self, f: F) { f(); }
        pub fn spawn_broadcast<F: Fn(BroadcastContext) + Send + Sync + 'static>(&self, f: F) {
            f(BroadcastContext);
        }
        pub fn install<F: FnOnce() -> R + Send, R: Send>(&self, f: F) -> R { f() }
    }
}

pub mod scope {
    use std::marker::PhantomData;

    pub struct Scope<'s>(PhantomData<&'s ()>);
    impl<'s> Scope<'s> {
        pub fn spawn<F: FnOnce(&Scope<'s>) + Send + 's>(&self, f: F) { f(self); }
        pub fn spawn_fifo<F: FnOnce(&Scope<'s>) + Send + 's>(&self, f: F) { f(self); }
    }

    pub struct ScopeFifo<'s>(PhantomData<&'s ()>);
    impl<'s> ScopeFifo<'s> {
        pub fn spawn_fifo<F: FnOnce(&ScopeFifo<'s>) + Send + 's>(&self, f: F) { f(self); }
    }

    pub fn scope<'s, F: FnOnce(&Scope<'s>) -> R + Send, R: Send>(f: F) -> R {
        f(&Scope(PhantomData))
    }
}

pub mod join {
    pub fn join<A, B, RA, RB>(a: A, b: B) -> (RA, RB)
    where
        A: FnOnce() -> RA + Send,
        B: FnOnce() -> RB + Send,
        RA: Send,
        RB: Send,
    {
        (a(), b())
    }
}

pub use broadcast::{BroadcastContext, spawn_broadcast};
pub use join::join;
pub use scope::{Scope, ScopeFifo, scope};
pub use spawn::{spawn, spawn_fifo};
pub use thread_pool::ThreadPool;
";

#[test]
fn blocking_in_async_rayon_core_offload_and_blocking_calls() {
    let root = scratch_workspace("rayon-core");
    write_ws_file(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    write_ws_file(
        &root,
        "stubs/rayon-core/Cargo.toml",
        "[package]\nname = \"rayon-core\"\nversion = \"1.12.1\"\nedition = \"2024\"\n",
    );
    write_ws_file(&root, "stubs/rayon-core/src/lib.rs", RAYON_CORE_STUB_SRC);
    write_ws_file(
        &root,
        "stubs/rayon/Cargo.toml",
        "[package]\nname = \"rayon\"\nversion = \"1.10.0\"\nedition = \"2024\"\n\n[dependencies]\nrayon-core = { path = \"../rayon-core\" }\n",
    );
    write_ws_file(&root, "stubs/rayon/src/lib.rs", "pub use rayon_core::*;\n");
    write_ws_file(
        &root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nrayon = { path = \"../stubs/rayon\" }\n",
    );
    write_ws_file(
        &root,
        "app/src/lib.rs",
        r#"fn read_disk() -> usize {
    std::fs::read("data").map_or(0, |v| v.len())
}

pub async fn ok_rayon_spawn() {
    rayon::spawn(|| {
        let _ = std::fs::read("a");
        let _ = read_disk();
    });
}

pub async fn ok_rayon_spawn_fifo() {
    rayon::spawn_fifo(|| {
        let _ = std::fs::read("a");
    });
}

pub async fn ok_rayon_spawn_broadcast() {
    rayon::spawn_broadcast(|_| {
        let _ = std::fs::read("a");
    });
}

pub async fn ok_pool_spawns(pool: &rayon::ThreadPool) {
    pool.spawn(|| {
        let _ = std::fs::read("a");
    });
    pool.spawn_fifo(|| {
        let _ = std::fs::read("a");
    });
    pool.spawn_broadcast(|_| {
        let _ = std::fs::read("a");
    });
}

pub async fn ok_scope_spawns(s: &rayon::Scope<'_>, sf: &rayon::ScopeFifo<'_>) {
    s.spawn(|_| {
        let _ = std::fs::read("a");
    });
    s.spawn_fifo(|_| {
        let _ = std::fs::read("a");
    });
    sf.spawn_fifo(|_| {
        let _ = std::fs::read("a");
    });
}

pub async fn bad_rayon_join() -> (usize, usize) {
    rayon::join(read_disk, || 1)
}

pub async fn bad_rayon_scope() -> usize {
    rayon::scope(|_| read_disk())
}

pub async fn bad_pool_install(pool: &rayon::ThreadPool) -> usize {
    pool.install(|| std::fs::read("a").map_or(0, |v| v.len()))
}
"#,
    );

    let found: BTreeSet<String> = reports(root, "blocking-in-async")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "app::bad_pool_install".to_owned(),
            "app::bad_rayon_join".to_owned(),
            "app::bad_rayon_scope".to_owned(),
        ])
    );
}

#[test]
fn blocking_in_async_ignores_async_like_sync_preamble() {
    let root = scratch_workspace("async-preamble");
    write_ws_file(
        &root,
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    );
    write_ws_file(
        &root,
        "src/lib.rs",
        "use std::future::Future;
use std::pin::Pin;

fn sync_read_helper(path: &str) -> usize {
    std::fs::read(path).map_or(0, |v| v.len())
}

// Negative: blocking work happens in the synchronous preamble before returning the future.
pub fn ok_preamble_direct(path: &str) -> Pin<Box<dyn Future<Output = usize> + Send>> {
    let len = std::fs::read(path).map_or(0, |v| v.len());
    Box::pin(async move { len })
}

pub fn ok_preamble_transitive_boxed(path: &str) -> Pin<Box<dyn Future<Output = usize> + Send>> {
    let len = sync_read_helper(path);
    Box::pin(async move { len })
}

pub fn ok_preamble_transitive_impl_future(path: &str) -> impl Future<Output = usize> {
    let len = sync_read_helper(path);
    async move { len }
}

// Positive: blocking work runs inside the returned `async move` block.
pub fn bad_boxed_body_transitive(path: String) -> Pin<Box<dyn Future<Output = usize> + Send>> {
    Box::pin(async move { sync_read_helper(&path) })
}

pub fn bad_impl_future_body_transitive(path: String) -> impl Future<Output = usize> {
    async move { sync_read_helper(&path) }
}

pub fn bad_preamble_plus_body(path: String) -> impl Future<Output = usize> {
    let before = sync_read_helper(&path);
    async move { before + sync_read_helper(&path) }
}

// Positive: an `async fn` calling `ok_preamble_transitive_impl_future` executes its sync
// preamble on the async executor.
pub async fn bad_async_caller_of_preamble(path: &str) -> usize {
    ok_preamble_transitive_impl_future(path).await
}
",
    );

    let found: BTreeSet<String> = reports(root, "blocking-in-async")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "app::bad_async_caller_of_preamble".to_owned(),
            "app::bad_boxed_body_transitive".to_owned(),
            "app::bad_impl_future_body_transitive".to_owned(),
            "app::bad_preamble_plus_body".to_owned(),
        ])
    );
}

const WALKDIR_STUB_SRC: &str = "pub struct DirEntry;
pub struct WalkDir;
pub struct IntoIter;

impl WalkDir {
    pub fn new(_root: &str) -> Self { Self }
}

impl IntoIterator for WalkDir {
    type Item = Result<DirEntry, ()>;
    type IntoIter = IntoIter;

    fn into_iter(self) -> IntoIter { IntoIter }
}

impl Iterator for IntoIter {
    type Item = Result<DirEntry, ()>;

    fn next(&mut self) -> Option<Self::Item> { None }
}
";

const GLOBWALK_STUB_SRC: &str = "pub struct GlobWalker;
pub struct GlobWalkerBuilder;

impl GlobWalkerBuilder {
    pub fn from_patterns(_base: &str, _patterns: &[&str]) -> Self { Self }
    pub fn build(self) -> Result<GlobWalker, ()> { Ok(GlobWalker) }
}
";

const BLOCKING_IO_WALK_APP_SRC: &str = r#"use std::io::{BufRead as _, BufReader, BufWriter, Cursor, LineWriter, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::time::Duration;

// Positive: blocking std::io handles (direct and buffered).
pub async fn bad_stdin_read(stdin: &mut std::io::Stdin) -> usize {
    let mut s = String::new();
    stdin.read_to_string(&mut s).unwrap_or(0)
}

pub async fn bad_stdin_lock_read_line(lock: &mut std::io::StdinLock<'_>) -> usize {
    let mut s = String::new();
    lock.read_line(&mut s).unwrap_or(0)
}

pub async fn bad_child_stdin_write(stdin: &mut ChildStdin) {
    let _ = stdin.write_all(b"cmd\n");
}

pub async fn bad_child_stdout_read(stdout: &mut ChildStdout) -> usize {
    let mut s = String::new();
    stdout.read_to_string(&mut s).unwrap_or(0)
}

pub async fn bad_child_stderr_read(stderr: &mut ChildStderr) -> usize {
    let mut s = String::new();
    stderr.read_to_string(&mut s).unwrap_or(0)
}

pub async fn bad_tcp_stream_read(stream: &mut TcpStream) -> usize {
    let mut buf = [0u8; 8];
    stream.read(&mut buf).unwrap_or(0)
}

pub async fn bad_buf_reader_tcp(reader: &mut BufReader<TcpStream>) -> usize {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap_or(0)
}

pub async fn bad_buf_writer_child(writer: &mut BufWriter<ChildStdin>) {
    let _ = writer.write_all(b"hi");
}

pub async fn bad_line_writer_tcp(writer: &mut LineWriter<TcpStream>) {
    let _ = writer.write_all(b"hi\n");
}

pub async fn bad_tcp_connect_timeout(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok()
}

pub async fn bad_tcp_listener_accept(listener: &TcpListener) -> bool {
    listener.accept().is_ok()
}

pub async fn bad_walkdir_iter() -> usize {
    walkdir::WalkDir::new(".").into_iter().count()
}

pub async fn bad_walkdir_for_loop() -> usize {
    let mut n = 0;
    for _ in walkdir::WalkDir::new(".") {
        n += 1;
    }
    n
}

pub async fn bad_walkdir_next(iter: &mut walkdir::IntoIter) -> bool {
    iter.next().is_some()
}

pub async fn bad_globwalk_build() -> bool {
    globwalk::GlobWalkerBuilder::from_patterns(".", &["*.rs"])
        .build()
        .is_ok()
}

// Negative: in-memory I/O, stdout/stderr, and WalkDir::new constructed before offload.
pub async fn ok_stdout_write() {
    let _ = std::io::stdout().write_all(b"ok\n");
}

pub async fn ok_stderr_write() {
    let _ = std::io::stderr().write_all(b"ok\n");
}

pub async fn ok_cursor_read(cursor: &mut Cursor<Vec<u8>>) -> usize {
    let mut s = String::new();
    cursor.read_to_string(&mut s).unwrap_or(0)
}

pub async fn ok_slice_read(mut slice: &[u8]) -> usize {
    let mut s = String::new();
    slice.read_to_string(&mut s).unwrap_or(0)
}

pub async fn ok_vec_write(buf: &mut Vec<u8>) {
    let _ = buf.write_all(b"ok");
}

pub async fn ok_walkdir_new_before_offload() {
    let walker = walkdir::WalkDir::new(".");
    let _ = std::thread::spawn(move || walker.into_iter().count());
}
"#;

#[test]
fn blocking_in_async_catches_std_io_handles_net_and_walk_models() {
    let root = scratch_workspace("blocking-io-walk");
    write_ws_file(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    write_ws_file(
        &root,
        "stubs/walkdir/Cargo.toml",
        "[package]\nname = \"walkdir\"\nversion = \"2.5.0\"\nedition = \"2024\"\n",
    );
    write_ws_file(&root, "stubs/walkdir/src/lib.rs", WALKDIR_STUB_SRC);
    write_ws_file(
        &root,
        "stubs/globwalk/Cargo.toml",
        "[package]\nname = \"globwalk\"\nversion = \"0.9.1\"\nedition = \"2024\"\n",
    );
    write_ws_file(&root, "stubs/globwalk/src/lib.rs", GLOBWALK_STUB_SRC);
    write_ws_file(
        &root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nwalkdir = { path = \"../stubs/walkdir\" }\nglobwalk = { path = \"../stubs/globwalk\" }\n",
    );
    let mut app_src = BLOCKING_IO_WALK_APP_SRC.to_owned();
    if cfg!(unix) {
        app_src.push_str(
            "\npub async fn bad_unix_stream_read(stream: &mut std::os::unix::net::UnixStream) -> usize {\n    let mut buf = [0u8; 8];\n    stream.read(&mut buf).unwrap_or(0)\n}\n",
        );
    }
    write_ws_file(&root, "app/src/lib.rs", &app_src);

    let diags = reports(root, "blocking-in-async");
    let found: BTreeSet<String> = diags.iter().map(|d| d.key.clone()).collect();
    let mut expected = BTreeSet::from([
        "app::bad_buf_reader_tcp".to_owned(),
        "app::bad_buf_writer_child".to_owned(),
        "app::bad_child_stderr_read".to_owned(),
        "app::bad_child_stdin_write".to_owned(),
        "app::bad_child_stdout_read".to_owned(),
        "app::bad_globwalk_build".to_owned(),
        "app::bad_line_writer_tcp".to_owned(),
        "app::bad_stdin_lock_read_line".to_owned(),
        "app::bad_stdin_read".to_owned(),
        "app::bad_tcp_connect_timeout".to_owned(),
        "app::bad_tcp_listener_accept".to_owned(),
        "app::bad_tcp_stream_read".to_owned(),
        "app::bad_walkdir_for_loop".to_owned(),
        "app::bad_walkdir_iter".to_owned(),
        "app::bad_walkdir_next".to_owned(),
    ]);
    if cfg!(unix) {
        expected.insert("app::bad_unix_stream_read".to_owned());
    }
    assert_eq!(found, expected);
    assert!(
        report(&diags, "app::bad_tcp_stream_read")
            .message
            .contains("<std::net::TcpStream as std::io::Read>::read"),
        "{}",
        report(&diags, "app::bad_tcp_stream_read").message
    );
}

const GPUI_SCHEDULER_STUB_SRC: &str = "pub struct Task<R>(pub Option<R>);

impl<R> Task<R> {
    pub fn detach(self) {}
}

pub struct Scheduler;

impl Scheduler {
    pub fn spawn<R>(&self, _fut: impl core::future::Future<Output = R> + 'static) -> Task<R> {
        Task(None)
    }
}
";

const GPUI_DETACH_STUB_SRC: &str = r#"#[derive(Debug)]
pub struct Released;

impl std::fmt::Display for Released {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("released")
    }
}

impl std::error::Error for Released {}

pub struct WeakEntity<T>(pub Option<T>);
impl<T> WeakEntity<T> {
    pub fn update<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> Result<R, Released> {
        self.0.as_mut().map(f).ok_or(Released)
    }
}

pub struct AsyncWindowContext;
impl AsyncWindowContext {
    pub fn update<R>(&self, f: impl FnOnce(&mut u32) -> R) -> Result<R, Released> {
        let mut v = 0;
        Ok(f(&mut v))
    }
}

pub struct Task<R>(pub Option<R>);
impl<R> Task<R> {
    pub fn detach(self) {}
}

pub struct Context;
impl Context {
    pub fn spawn<Fut, R>(&self, _f: impl FnOnce(WeakEntity<u32>, AsyncWindowContext) -> Fut) -> Task<R>
    where
        Fut: core::future::Future<Output = R> + 'static,
    {
        Task(None)
    }

    pub fn spawn_in<Fut, R>(
        &self,
        _window: u32,
        _f: impl FnOnce(WeakEntity<u32>, AsyncWindowContext) -> Fut,
    ) -> Task<R>
    where
        Fut: core::future::Future<Output = R> + 'static,
    {
        Task(None)
    }
}

pub struct BackgroundExecutor;
impl BackgroundExecutor {
    pub fn spawn<R>(&self, _fut: impl core::future::Future<Output = R> + 'static) -> Task<R> {
        Task(None)
    }
}
"#;

const GPUI_DETACH_APP_SRC: &str = r#"async fn fallible_job() -> std::io::Result<usize> {
    Ok(std::fs::read("a")?.len())
}

// Positive: real fallible errors detached via gpui::Task::detach / gpui_scheduler::Task::detach.
pub fn bad_detach_io(cx: &gpui::Context) {
    cx.spawn(async move |_, _| -> std::io::Result<()> {
        let _ = std::fs::read("a")?;
        Ok(())
    })
    .detach();
}

pub fn bad_detach_mixed_normal_and_io(cx: &gpui::Context) {
    cx.spawn(async move |mut e, _| -> Result<(), Box<dyn std::error::Error>> {
        let _ = std::fs::read("a")?;
        e.update(|n| *n += 1)?;
        Ok(())
    })
    .detach();
}

pub fn bad_detach_double_try(cx: &gpui::Context) {
    cx.spawn(async move |mut e, _| -> Result<(), Box<dyn std::error::Error>> {
        let _ = e.update(|_| std::fs::read("a"))??;
        Ok(())
    })
    .detach();
}

pub fn bad_detach_explicit_err(cx: &gpui::Context) {
    cx.spawn(async move |mut e, _| -> Result<(), &'static str> {
        if e.update(|n| *n += 1).is_err() {
            return Err("failed");
        }
        Ok(())
    })
    .detach();
}

pub fn bad_detach_scheduler_task(sched: &gpui_scheduler::Scheduler) {
    sched
        .spawn(async move { std::fs::read("a") })
        .detach();
}

pub fn bad_detach_fn_call(bg: &gpui::BackgroundExecutor) {
    bg.spawn(fallible_job()).detach();
}

pub fn bad_detach_spawn_in_fallible(cx: &gpui::Context) {
    cx.spawn_in(0, async move |_, _| std::fs::read("a")).detach();
}

// Negative: detached tasks whose Result errors come ONLY from gpui normal_err calls,
// plus infallible unit tasks and kept tasks.
pub fn ok_detach_only_weak_update_try(cx: &gpui::Context) {
    cx.spawn(async move |mut e, _| -> Result<(), gpui::Released> {
        e.update(|n| *n += 1)?;
        Ok(())
    })
    .detach();
}

pub fn ok_detach_only_weak_update_tail(cx: &gpui::Context) {
    cx.spawn(async move |mut e, _| e.update(|n| *n += 1))
        .detach();
}

pub fn ok_detach_closure_async_block_only_normal_err(cx: &gpui::Context) {
    cx.spawn(|mut e, _| async move {
        e.update(|n| *n += 1)?;
        Ok::<(), gpui::Released>(())
    })
    .detach();
}

pub fn ok_detach_spawn_in_only_window_update(cx: &gpui::Context) {
    cx.spawn_in(0, async move |_, win| -> Result<(), gpui::Released> {
        win.update(|n| *n += 1)?;
        Ok(())
    })
    .detach();
}

pub fn ok_detach_let_bound_only_normal_err(cx: &gpui::Context) {
    let task = cx.spawn(async move |mut e, _| -> Result<(), gpui::Released> {
        e.update(|n| *n += 1)?;
        Ok(())
    });
    task.detach();
}

pub fn ok_detach_unit(cx: &gpui::Context) {
    cx.spawn(async move |_, _| {}).detach();
}

pub fn ok_kept_fallible(cx: &gpui::Context) -> gpui::Task<std::io::Result<Vec<u8>>> {
    cx.spawn(async move |_, _| std::fs::read("a"))
}
"#;

#[test]
fn detached_fallible_task_gpui_detach_and_normal_err_guardrail() {
    let root = scratch_workspace("gpui-detach");
    write_ws_file(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    write_ws_file(
        &root,
        "stubs/gpui-scheduler/Cargo.toml",
        "[package]\nname = \"gpui-scheduler\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_ws_file(
        &root,
        "stubs/gpui-scheduler/src/lib.rs",
        GPUI_SCHEDULER_STUB_SRC,
    );
    write_ws_file(
        &root,
        "stubs/gpui/Cargo.toml",
        "[package]\nname = \"gpui\"\nversion = \"0.3.0\"\nedition = \"2024\"\n\n[dependencies]\ngpui-scheduler = { path = \"../gpui-scheduler\" }\n",
    );
    write_ws_file(&root, "stubs/gpui/src/lib.rs", GPUI_DETACH_STUB_SRC);
    write_ws_file(
        &root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ngpui = { path = \"../stubs/gpui\" }\ngpui-scheduler = { path = \"../stubs/gpui-scheduler\" }\n",
    );
    write_ws_file(&root, "app/src/lib.rs", GPUI_DETACH_APP_SRC);

    let found: BTreeSet<String> = reports(root, "detached-fallible-task")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "app::bad_detach_double_try".to_owned(),
            "app::bad_detach_explicit_err".to_owned(),
            "app::bad_detach_fn_call".to_owned(),
            "app::bad_detach_io".to_owned(),
            "app::bad_detach_mixed_normal_and_io".to_owned(),
            "app::bad_detach_scheduler_task".to_owned(),
            "app::bad_detach_spawn_in_fallible".to_owned(),
        ])
    );
}

#[test]
fn held_across_await_catches_tokio_watch_ref() {
    let root = scratch_workspace("tokio-watch-ref");
    write_ws_file(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    write_ws_file(
        &root,
        "stubs/tokio/Cargo.toml",
        "[package]\nname = \"tokio\"\nversion = \"1.40.0\"\nedition = \"2024\"\n",
    );
    write_ws_file(
        &root,
        "stubs/tokio/src/lib.rs",
        "pub mod sync {
    pub mod watch {
        use std::ops::Deref;

        pub struct Receiver<T>(pub T);
        pub struct Ref<'a, T>(&'a T);

        impl<T> Receiver<T> {
            pub fn borrow(&self) -> Ref<'_, T> {
                Ref(&self.0)
            }
        }

        impl<T> Deref for Ref<'_, T> {
            type Target = T;
            fn deref(&self) -> &T {
                self.0
            }
        }
    }
}
",
    );
    write_ws_file(
        &root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ntokio = { path = \"../stubs/tokio\" }\n",
    );
    write_ws_file(
        &root,
        "app/src/lib.rs",
        "use tokio::sync::watch::Receiver;

async fn yield_now() {}

pub async fn bad_watch_ref_held(rx: &Receiver<u32>) -> u32 {
    let r = rx.borrow();
    yield_now().await;
    *r
}

pub async fn ok_watch_ref_dropped(rx: &Receiver<u32>) -> u32 {
    let val = *rx.borrow();
    yield_now().await;
    val
}
",
    );

    let found: BTreeSet<String> = reports(root, "held-across-await")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from(["app::bad_watch_ref_held:tokio::sync::watch::Ref".to_owned()])
    );
}

// === Audit Batch 4 ===

#[test]
fn audit_b4_fp5_clap_parse_flags_and_initialized_serialize_outputs() {
    let found = only(
        "audit_b4_config_fields",
        None,
        korsai::Lint::InertConfigField,
    );
    assert_eq!(
        found,
        BTreeSet::from([
            "inert-config-field b4_config::Cli::truly_inert_flag".to_owned(),
            "inert-config-field b4_config::DeserOnlyConfig::deser_only_unused".to_owned(),
            "inert-config-field b4_config::LockConfig::unused_default".to_owned(),
            "inert-config-field b4_config::LockConfig::unused_opt".to_owned(),
            "inert-config-field b4_config::RoundTripConfig::dead_roundtrip".to_owned(),
            "inert-config-field b4_config::VcsEntry::unused_vcs_field".to_owned(),
        ])
    );
}

#[test]
fn audit_b4_fp7_dyn_unit_structs_and_cfg_gated_single_impls() {
    let found = only("audit_b4_traits", None, korsai::Lint::SingleImplTrait);
    assert_eq!(
        found,
        BTreeSet::from([
            "single-impl-trait b4_traits::BadSingleDyn".to_owned(),
            "single-impl-trait b4_traits::PlainSingle".to_owned(),
        ])
    );
}

#[test]
fn test_code_that_fills_a_dyn_trait_counts_for_single_impl_trait() {
    let found = |root: PathBuf| {
        keyed(
            &run(&Configuration {
                root,
                only: vec![korsai::Lint::SingleImplTrait],
                ..Configuration::default()
            })
            .unwrap(),
        )
    };
    let root = workspace("dyn_test_doubles", None);
    assert_eq!(
        found(root.clone()),
        BTreeSet::from(["single-impl-trait app::Printer".to_owned()])
    );

    fs::write(
        root.join("korsai.toml"),
        "[rules.single-impl-trait]\ncount_test_impls = false\n",
    )
    .unwrap();
    assert_eq!(
        found(root),
        BTreeSet::from(
            ["Clock", "Index", "Mailer", "Printer", "Queue", "Store"]
                .map(|name| format!("single-impl-trait app::{name}"))
        )
    );
}

#[test]
fn audit_b4_fp15b_and_fn10a_generics_parens_and_own_trait_impls() {
    let found = only_found(
        "audit_b4_generics",
        None,
        korsai::Lint::SingleInstantiationGeneric,
    );
    assert_eq!(
        keyed(&found),
        BTreeSet::from([
            "single-instantiation-generic b4_generics::LayeredMap<K>".to_owned(),
            "single-instantiation-generic b4_generics::LayeredMap<V>".to_owned(),
            "single-instantiation-generic b4_generics::MultiMap<V>".to_owned(),
            "single-instantiation-generic b4_generics::take_stream<R>".to_owned(),
        ])
    );
    let stream_diag = found
        .iter()
        .find(|d| d.key == "b4_generics::take_stream<R>")
        .expect("expected single-instantiation-generic finding for take_stream<R>");
    assert!(
        stream_diag.message.contains("&mut (dyn ") && stream_diag.message.contains(" + "),
        "expected parenthesized multi-bound dyn ref in message, got: {}",
        stream_diag.message
    );
    assert!(
        stream_diag.fix.contains("&mut (dyn "),
        "expected parenthesized multi-bound dyn ref in fix, got: {}",
        stream_diag.fix
    );
}

#[test]
fn audit_b4_fn8_constant_struct_and_json_stubs() {
    let found = only_found("audit_b4_stubs", None, korsai::Lint::FakeImplementation);
    assert_eq!(
        keyed(&found),
        BTreeSet::from([
            "fake-implementation b4_stubs::Client::build_receipt".to_owned(),
            "fake-implementation b4_stubs::Client::fetch_profile".to_owned(),
            "fake-implementation b4_stubs::Client::query_metrics".to_owned(),
            "fake-implementation b4_stubs::Client::sync_remote".to_owned(),
        ])
    );
    let from_string = found
        .iter()
        .find(|d| d.key == "b4_stubs::Client::sync_remote")
        .expect("expected finding for sync_remote");
    assert!(
        from_string
            .evidence
            .iter()
            .any(|e| e.contains("return value calls it a placeholder")),
        "expected return-value marker evidence, got: {:?}",
        from_string.evidence
    );
}

// === Audit Batch 5 ===

const AUDIT_BATCH_5_CLOCK_APP_SRC: &str = r#"use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MyInstant(Instant);

impl MyInstant {
    pub fn now() -> Self {
        Self(Instant::now())
    }

    pub fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    pub fn saturating_duration_since(&self, earlier: Self) -> Duration {
        self.0.saturating_duration_since(earlier.0)
    }

    pub fn checked_add(&self, d: Duration) -> Option<Self> {
        self.0.checked_add(d).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::MyInstant;
    use std::time::Duration;
    use test_macro::custom_test;

    fn ready() -> bool {
        true
    }

    // ---- positive cases (must NOT be flagged) ----

    #[test]
    fn ok_wrapper_instant_elapsed_poll() {
        let start = MyInstant::now();
        loop {
            if ready() {
                break;
            }
            if start.elapsed() > Duration::from_secs(5) {
                panic!("timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn ok_wrapper_instant_now_while_poll() {
        let start = MyInstant::now();
        let deadline = start.checked_add(Duration::from_secs(5)).unwrap_or(start);
        while !ready() && MyInstant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn ok_wrapper_saturating_duration_since_poll() {
        let start = MyInstant::now();
        loop {
            if ready() {
                break;
            }
            if MyInstant::now().saturating_duration_since(start) > Duration::from_secs(5) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn ok_counter_bounded_loop_panic() {
        let mut attempts = 0usize;
        loop {
            if ready() {
                break;
            }
            attempts += 1;
            if attempts >= 10 {
                panic!("timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn ok_counter_bounded_while_conjunct() {
        let mut attempts = 0usize;
        while !ready() && attempts < 10 {
            attempts += 1;
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn ok_counter_bounded_while_inner_break() {
        let mut attempts = 0usize;
        while attempts < 10 {
            if ready() {
                break;
            }
            attempts = attempts + 1;
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[custom_test]
    #[ignore]
    fn ok_custom_macro_ignore_below() {
        std::thread::sleep(Duration::from_millis(50));
    }

    #[ignore = "slow"]
    #[custom_test]
    fn ok_custom_macro_ignore_above() {
        std::thread::sleep(Duration::from_millis(50));
    }

    // ---- negative cases (MUST be flagged) ----

    #[test]
    fn bad_pure_counter_while_delay() {
        let mut i = 0usize;
        while i < 5 {
            i += 1;
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn bad_pure_counter_loop_delay() {
        let mut i = 0usize;
        loop {
            i += 1;
            if i >= 5 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn bad_unbounded_counter_never_checked() {
        let mut i = 0usize;
        loop {
            if ready() {
                break;
            }
            i += 1;
            let _ = i;
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Mentioning #[ignore] in a comment must not hide a real test.
    #[custom_test]
    fn bad_custom_macro_not_ignored() {
        std::thread::sleep(Duration::from_millis(50));
    }
}
"#;

const AUDIT_BATCH_5_PANIC_PROOFS_SRC: &str = r#"// ---- FP-13(a): floor_char_boundary / ceil_char_boundary ----

pub fn ok_floor_prefix(s: &str, n: usize) -> &str {
    let safe_pos = s.floor_char_boundary(n);
    &s[..safe_pos]
}

pub fn ok_floor_inline(s: &str, n: usize) -> &str {
    &s[..s.floor_char_boundary(n)]
}

pub fn ok_ceil_suffix(s: &str, n: usize) -> &str {
    let safe_pos = s.ceil_char_boundary(n);
    &s[safe_pos..]
}

pub fn ok_floor_range_ordered(s: &str, a: usize, b: usize) -> Option<&str> {
    let start = s.floor_char_boundary(a);
    let end = s.ceil_char_boundary(b);
    if start <= end {
        Some(&s[start..end])
    } else {
        None
    }
}

pub fn ok_floor_from_zero(s: &str, n: usize) -> &str {
    &s[0..s.floor_char_boundary(n)]
}

pub fn bad_floor_range_unordered(s: &str, a: usize, b: usize) -> &str {
    let start = s.floor_char_boundary(a);
    let end = s.ceil_char_boundary(b);
    &s[start..end]
}

pub fn bad_floor_other_string<'a>(s: &'a str, other: &str, n: usize) -> &'a str {
    let pos = other.floor_char_boundary(n);
    &s[..pos]
}

// ---- FP-13(b): searched_cut with str::len and non-ASCII exact length ----

pub fn ok_find_plus_lit_len(s: &str) -> Option<&str> {
    let start = s.find(" [env: ")?;
    Some(&s[start + " [env: ".len()..])
}

pub fn ok_find_plus_pat_len<'a>(s: &'a str, pat: &str) -> Option<&'a str> {
    let start = s.find(pat)?;
    Some(&s[start + pat.len()..])
}

pub fn ok_find_non_ascii_exact_len(s: &str) -> Option<&str> {
    let start = s.find("—")?;
    Some(&s[start + "—".len()..])
}

pub fn ok_find_non_ascii_exact_bytes(s: &str) -> Option<&str> {
    let start = s.find("—")?;
    Some(&s[start + 3..])
}

pub fn bad_find_non_ascii_partial_bytes(s: &str) -> Option<&str> {
    let start = s.find("—")?;
    Some(&s[start + 1..])
}

pub fn bad_find_plus_other_pat_len<'a>(s: &'a str, pat: &str, other: &str) -> Option<&'a str> {
    let start = s.find(pat)?;
    Some(&s[start + other.len()..])
}

// ---- FP-13(c): Option::is_some_and / Option::map + as_bytes ----

pub fn ok_is_some_and_as_bytes(after: &str) -> bool {
    after.find("foo").is_some_and(|pos| after.as_bytes()[pos] == b'f')
}

pub fn ok_map_slice_and_bytes(after: &str) -> Option<(&str, u8)> {
    after.find("foo").map(|pos| (&after[pos..], after.as_bytes()[pos]))
}

pub fn bad_is_some_and_plus_one(after: &str) -> bool {
    after.find("foo").is_some_and(|pos| after.as_bytes()[pos + 1] == b'o')
}

pub fn bad_is_some_and_mutated(mut after: String) -> bool {
    after.find("foo").is_some_and(|pos| {
        after.clear();
        after.as_bytes()[pos] == b'f'
    })
}

// ---- FP-13(d): #[doc(hidden)] ----

#[doc(hidden)]
pub fn ok_doc_hidden_fn() {
    panic!("macro support");
}

#[doc(hidden)]
pub mod __private {
    pub fn ok_hidden_mod_fn() {
        panic!("private macro helper");
    }

    pub fn called_by_public_api() {
        panic!("reached from real pub");
    }
}

#[doc(hidden)]
pub struct HiddenHelper;

impl HiddenHelper {
    pub fn ok_hidden_type_method(&self) {
        panic!("hidden type");
    }
}

pub fn bad_pub_reaches_doc_hidden() {
    __private::called_by_public_api();
}
"#;

const AUDIT_BATCH_5_LOOKUP_PROOFS_SRC: &str =
    "use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

// ---- positive cases (must NOT be flagged) ----

pub fn ok_vec_pop_after_is_empty(mut v: Vec<i32>) -> i32 {
    if !v.is_empty() {
        v.pop().unwrap()
    } else {
        0
    }
}

pub fn ok_vec_pop_in_while(mut v: Vec<i32>) -> i32 {
    let mut sum = 0;
    while !v.is_empty() {
        sum += v.pop().unwrap();
    }
    sum
}

pub fn ok_vec_deque_ends(mut d: VecDeque<i32>) -> (i32, i32, i32, i32) {
    if d.is_empty() {
        return (0, 0, 0, 0);
    }
    let a = *d.front().unwrap();
    let b = *d.back().unwrap();
    *d.front_mut().unwrap() += 1;
    *d.back_mut().unwrap() += 1;
    let c = d.pop_front().unwrap();
    (a, b, c, 0)
}

pub fn ok_vec_deque_pop_back(mut d: VecDeque<i32>) -> i32 {
    if !d.is_empty() {
        d.pop_back().unwrap()
    } else {
        0
    }
}

pub fn ok_vec_into_iter_next(v: Vec<i32>) -> i32 {
    if v.len() == 1 {
        v.into_iter().next().unwrap()
    } else {
        0
    }
}

pub fn ok_deque_iter_next(d: &VecDeque<i32>) -> i32 {
    if !d.is_empty() {
        *d.iter().next().unwrap()
    } else {
        0
    }
}

pub fn ok_hash_set_iter_next(s: &HashSet<i32>) -> i32 {
    if !s.is_empty() {
        *s.iter().next().unwrap()
    } else {
        0
    }
}

pub fn ok_btree_set_iter_next(s: &BTreeSet<i32>) -> i32 {
    if s.len() == 1 {
        *s.iter().next().unwrap()
    } else {
        0
    }
}

pub fn ok_hash_map_iter_next(m: &HashMap<i32, i32>) -> i32 {
    if !m.is_empty() {
        *m.iter().next().unwrap().0
    } else {
        0
    }
}

pub fn ok_btree_map_iter_next(m: &BTreeMap<i32, i32>) -> i32 {
    if m.len() == 1 {
        *m.iter().next().unwrap().0
    } else {
        0
    }
}

// ---- negative cases (MUST be flagged) ----

pub fn bad_unchecked_pop(mut v: Vec<i32>) -> i32 {
    v.pop().unwrap()
}

pub fn bad_double_pop_after_single_check(mut v: Vec<i32>) -> i32 {
    if !v.is_empty() {
        let _ = v.pop().unwrap();
        v.pop().unwrap()
    } else {
        0
    }
}

pub fn bad_pop_after_pop_is_some(mut v: Vec<i32>) -> i32 {
    if v.pop().is_some() {
        v.pop().unwrap()
    } else {
        0
    }
}

pub fn bad_unchecked_set_iter(s: &HashSet<i32>) -> i32 {
    *s.iter().next().unwrap()
}
";

const AUDIT_BATCH_5_TL_SORT_SRC: &str = r#"use std::cell::Cell;
use std::cmp::{Ordering, Reverse};

// ---- FN-6a(a): std::thread_local! ----

thread_local! {
    static SAFE_TL: Cell<u32> = Cell::new(42);
    static SAFE_CONST_TL: Cell<u32> = const { Cell::new(7) };
    static DIRECT_PANIC_TL: Cell<u32> = Cell::new(std::env::var("KORSAI_TL").unwrap().len() as u32);
    static HELPER_PANIC_TL: Cell<u32> = Cell::new(tl_helper_panic());
    static PRIVATE_PANIC_TL: Cell<u32> = Cell::new(private_tl_panic());
}

fn tl_helper_panic() -> u32 {
    panic!("thread_local helper boom")
}

fn private_tl_panic() -> u32 {
    panic!("private thread_local boom")
}

#[allow(dead_code)]
fn unused_private_caller() -> u32 {
    PRIVATE_PANIC_TL.with(Cell::get)
}

pub fn ok_use_safe_thread_locals() -> u32 {
    SAFE_TL.with(Cell::get) + SAFE_CONST_TL.with(Cell::get)
}

pub fn bad_use_direct_panic_tl() -> u32 {
    DIRECT_PANIC_TL.with(Cell::get)
}

pub fn bad_use_helper_panic_tl() -> u32 {
    HELPER_PANIC_TL.with(Cell::get)
}

// ---- FN-6a(b): slice::sort* -> workspace Ord / PartialOrd ----

#[derive(PartialEq)]
struct PanicOrd(f64);

impl Eq for PanicOrd {}

impl PartialOrd for PanicOrd {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PanicOrd {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.partial_cmp(&other.0).unwrap()
    }
}

#[derive(PartialEq)]
struct PanicKey(f64);

impl Eq for PanicKey {}

impl PartialOrd for PanicKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PanicKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.partial_cmp(&other.0).unwrap()
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct SafeDerived(u32);

pub fn bad_sort_calls_ord(raw: &[f64]) {
    let mut items: Vec<PanicOrd> = raw.iter().copied().map(PanicOrd).collect();
    items.sort();
}

pub fn bad_sort_unstable_by_key_calls_ord(items: &mut [(u32, f64)]) {
    items.sort_unstable_by_key(|x| Reverse(PanicKey(x.1)));
}

pub fn ok_sort_derived(items: &mut [SafeDerived]) {
    items.sort();
    items.sort_unstable();
}
"#;

#[test]
fn audit_batch_5_time_in_test_wrappers_counters_and_macro_ignore() {
    let root = scratch_workspace("audit-b5-clock");
    write_ws_file(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"test-macro\", \"app\"]\nresolver = \"2\"\n",
    );
    write_ws_file(
        &root,
        "test-macro/Cargo.toml",
        "[package]\nname = \"test-macro\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n",
    );
    // A custom `#[test]` proc-macro that strips `#[ignore]` before emitting `#[test]`,
    // matching how `nu_test_support::prelude::test` consumes `#[ignore]`.
    write_ws_file(
        &root,
        "test-macro/src/lib.rs",
        r##"
use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn custom_test(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let text = item.to_string();
    let stripped = text
        .replace("#[ignore = \"slow\"]", "")
        .replace("#[ignore]", "");
    let mut out = "#[test]\n".to_owned();
    out.push_str(&stripped);
    out.parse().unwrap()
}
"##,
    );
    write_ws_file(
        &root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dev-dependencies]\ntest-macro = { path = \"../test-macro\" }\n",
    );
    write_ws_file(&root, "app/src/lib.rs", AUDIT_BATCH_5_CLOCK_APP_SRC);

    let found: BTreeSet<String> = reports(root, "time-in-test")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "app::tests::bad_custom_macro_not_ignored".to_owned(),
            "app::tests::bad_pure_counter_loop_delay".to_owned(),
            "app::tests::bad_pure_counter_while_delay".to_owned(),
            "app::tests::bad_unbounded_counter_never_checked".to_owned(),
        ])
    );
}

#[test]
fn audit_batch_5_panic_proofs_and_doc_hidden() {
    let root = workspace("clean", None);
    fs::write(root.join("src/lib.rs"), AUDIT_BATCH_5_PANIC_PROOFS_SRC).unwrap();

    let panic_keys: BTreeSet<String> = reports(root.clone(), "panic-reachable-from-pub")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        panic_keys,
        BTreeSet::from([
            "clean::__private::called_by_public_api".to_owned(),
            "clean::bad_find_non_ascii_partial_bytes".to_owned(),
            "clean::bad_find_plus_other_pat_len".to_owned(),
            "clean::bad_floor_other_string".to_owned(),
            "clean::bad_floor_range_unordered".to_owned(),
            "clean::bad_is_some_and_mutated".to_owned(),
            "clean::bad_is_some_and_plus_one".to_owned(),
        ])
    );

    // Guardrail: `#[doc(hidden)]` must NOT clear `ItemFlags::EXPORTED`, so `unwired-code`
    // must not falsely report doc-hidden public items.
    let unwired_keys: BTreeSet<String> = reports(root, "unwired-code")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(unwired_keys, BTreeSet::new());
}

#[test]
fn audit_batch_5_unwrap_on_lookup_proof_consistency() {
    let root = workspace("clean", None);
    fs::write(root.join("src/lib.rs"), AUDIT_BATCH_5_LOOKUP_PROOFS_SRC).unwrap();

    let found: BTreeSet<String> = reports(root, "unwrap-on-lookup")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "clean::bad_double_pop_after_single_check".to_owned(),
            "clean::bad_pop_after_pop_is_some".to_owned(),
            "clean::bad_unchecked_pop".to_owned(),
            "clean::bad_unchecked_set_iter".to_owned(),
        ])
    );
}

#[test]
fn audit_batch_5_thread_local_and_slice_sort_dispatch() {
    let root = workspace("clean", None);
    fs::write(root.join("src/lib.rs"), AUDIT_BATCH_5_TL_SORT_SRC).unwrap();

    let found = reports(root.clone(), "panic-reachable-from-pub");
    let panic_keys: BTreeSet<String> = found.iter().map(|d| d.key.clone()).collect();
    assert_eq!(
        panic_keys,
        BTreeSet::from([
            "clean::<PanicKey as Ord>::cmp".to_owned(),
            "clean::<PanicOrd as Ord>::cmp".to_owned(),
            "clean::DIRECT_PANIC_TL".to_owned(),
            "clean::tl_helper_panic".to_owned(),
        ])
    );
    assert!(
        report(&found, "clean::<PanicOrd as Ord>::cmp")
            .evidence
            .iter()
            .any(|e| e.contains("clean::bad_sort_calls_ord")),
        "{:?}",
        report(&found, "clean::<PanicOrd as Ord>::cmp").evidence
    );
    assert!(
        report(&found, "clean::<PanicKey as Ord>::cmp")
            .evidence
            .iter()
            .any(|e| e.contains("clean::bad_sort_unstable_by_key_calls_ord")),
        "{:?}",
        report(&found, "clean::<PanicKey as Ord>::cmp").evidence
    );
    assert!(
        report(&found, "clean::DIRECT_PANIC_TL")
            .evidence
            .iter()
            .any(|e| e.contains("clean::bad_use_direct_panic_tl")),
        "{:?}",
        report(&found, "clean::DIRECT_PANIC_TL").evidence
    );
    assert!(
        report(&found, "clean::tl_helper_panic")
            .evidence
            .iter()
            .any(|e| e.contains("clean::bad_use_helper_panic_tl")),
        "{:?}",
        report(&found, "clean::tl_helper_panic").evidence
    );

    // Ensure `thread_local!` does not introduce synthetic helper `unwired-code` FPs.
    let unwired_keys: BTreeSet<String> = reports(root, "unwired-code")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert!(
        !unwired_keys.iter().any(|k| {
            k.contains("__rust_std_internal")
                || k.contains("SAFE_TL")
                || k.contains("SAFE_CONST_TL")
        }),
        "unexpected unwired-code findings from thread_local!: {unwired_keys:?}"
    );
}

// === Audit Batch 6 ===

#[test]
fn audit_batch_6_accessor_beside_pub_field_guards_wider_fields_and_dev_only_packages() {
    let found = reports(
        workspace("audit_b6_accessor_pub", None),
        "accessor-beside-pub-field",
    );
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "app::sub::Entry::same_crate",
            "app::sub::Entry::same_pub",
            "app::sub::Entry::wider_crate",
            "app::sub::Entry::wider_pub",
        ])
    );

    let same_pub = report(&found, "app::sub::Entry::same_pub");
    assert!(
        !same_pub.edits.is_empty(),
        "matching pub/pub should still emit narrow_pub auto-fix"
    );
    assert!(
        same_pub.fix.contains("make the field `same_pub` private"),
        "{}",
        same_pub.fix
    );

    let same_crate = report(&found, "app::sub::Entry::same_crate");
    assert!(
        same_crate
            .fix
            .contains("make the field `same_crate` private"),
        "{}",
        same_crate.fix
    );

    for key in ["app::sub::Entry::wider_pub", "app::sub::Entry::wider_crate"] {
        let diag = report(&found, key);
        assert!(
            diag.edits.is_empty(),
            "{key} must not emit destructive narrow_pub edit: {:?}",
            diag.edits
        );
        assert!(
            !diag.fix.contains("make the field"),
            "{key} fix must not suggest privatizing wider field: {}",
            diag.fix
        );
        assert!(
            diag.fix.contains("delete"),
            "{key} fix should suggest deleting the narrower accessor: {}",
            diag.fix
        );
        assert_finding_quality(diag);
    }
}

#[test]
fn audit_batch_6_bool_literal_argument_exempts_builders_and_setters_only() {
    let found: BTreeSet<String> = reports(
        workspace("audit_b6_bool_arg", None),
        "bool-literal-argument",
    )
    .into_iter()
    .map(|d| d.key)
    .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "fx::Engine::run(fast)".to_owned(),
            "fx::Scene::draw(wireframe)".to_owned(),
            "fx::free_fn(flag)".to_owned(),
        ])
    );
}

#[test]
fn audit_batch_6_shim_reexport_skips_private_module_pub_use_and_type() {
    let found: BTreeSet<String> =
        reports(workspace("audit_b6_shim_reexport", None), "shim-reexport")
            .into_iter()
            .map(|d| d.key)
            .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "facade::PublicAlias".to_owned(),
            "facade::PublicUse".to_owned(),
        ])
    );
}

#[test]
fn audit_batch_6_field_leak_skips_chaining_lock_setters_and_phrases_private_fix() {
    let found = reports(workspace("audit_b6_field_leak", None), "field-leak");
    let keys: BTreeSet<&str> = found.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "fx::proc::ChildProcess::exposed",
            "fx::proc::ChildProcess::ticks",
        ])
    );

    let ticks = report(&found, "fx::proc::ChildProcess::ticks");
    assert!(
        !ticks.fix.contains("make `ChildProcess::ticks` private"),
        "already-private field fix should not tell user to make it private: {}",
        ticks.fix
    );
    assert!(
        ticks.fix.contains("ChildProcess::ticks_mut"),
        "already-private field fix should mention the exposing accessor: {}",
        ticks.fix
    );
    assert_finding_quality(ticks);

    let exposed = report(&found, "fx::proc::ChildProcess::exposed");
    assert!(
        exposed.fix.contains("make `ChildProcess::exposed` private"),
        "{}",
        exposed.fix
    );
    assert_finding_quality(exposed);
}

#[test]
fn audit_batch_6_duplicate_body_matches_cross_crate_methods_not_touching_self() {
    let found: BTreeSet<String> = reports(workspace("audit_b6_dup_body", None), "duplicate-body")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from(["crate_a::Alpha::compute,crate_b::Beta::compute".to_owned()])
    );
}

fn run_driver_direct(cwd: &Path, plan: &Path, facts_out: &Path, args: &[&str]) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_korsai-driver"))
        .current_dir(cwd)
        .env("KORSAI_PLAN", plan)
        .env("KORSAI_FACTS_OUT", facts_out)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "korsai-driver failed for {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write_non_cargo_workspace(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    fs::create_dir_all(root.join("crates/core_lib/src")).unwrap();
    fs::create_dir_all(root.join("crates/app/src")).unwrap();
    let out = root.join("bazel-out/bin");
    fs::create_dir_all(&out).unwrap();

    fs::write(root.join("korsai.toml"), "profile = \"slop\"\n").unwrap();
    fs::write(
        root.join("crates/core_lib/src/lib.rs"),
        "
pub fn used_by_app() -> usize {
    42
}

pub fn only_called_by_test() -> usize {
    7
}

pub fn totally_unused() -> usize {
    99
}

// korsai-ignore[unwired-code]: intentionally retained for suppression test
pub fn suppressed_unused() -> usize {
    100
}

pub async fn bad_blocking() {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

#[cfg(test)]
mod tests {
    use super::only_called_by_test;

    #[test]
    fn exercises_test_only_api() {
        assert_eq!(only_called_by_test(), 7);
    }
}
",
    )
    .unwrap();
    fs::write(
        root.join("crates/app/src/main.rs"),
        r#"
fn fallible() -> Result<(), std::io::Error> {
    Err(std::io::Error::other("boom"))
}

fn main() {
    let _n = core_lib::used_by_app();
    let _fut = core_lib::bad_blocking();
    let _ = fallible();
}
"#,
    )
    .unwrap();

    let core_plan = out.join("core_lib.plan.json");
    fs::write(
        &core_plan,
        serde_json::to_vec(&serde_json::json!({
            "packages": [{
                "package": "core_lib",
                "manifest_dir": "crates/core_lib",
                "lib_crate": "core_lib"
            }],
            "targets": [{
                "src_path": "crates/core_lib/src/lib.rs",
                "package": "core_lib",
                "crate_name": "core_lib",
                "target_kind": "lib"
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let app_plan = out.join("app.plan.json");
    fs::write(
        &app_plan,
        serde_json::to_vec(&serde_json::json!({
            "packages": [
                {
                    "package": "core_lib",
                    "manifest_dir": "crates/core_lib",
                    "lib_crate": "core_lib"
                },
                {
                    "package": "app",
                    "manifest_dir": "crates/app"
                }
            ],
            "targets": [{
                "src_path": "crates/app/src/main.rs",
                "package": "app",
                "crate_name": "app",
                "target_kind": "bin"
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    (out, core_plan, app_plan)
}

fn extract_non_cargo_manifest(root: &Path) -> PathBuf {
    let (out, core_plan, app_plan) = write_non_cargo_workspace(root);

    let core_rmeta = out.join("libcore_lib.rmeta");
    let core_rmeta_str = core_rmeta.display().to_string();
    run_driver_direct(
        root,
        &core_plan,
        &out.join("core_lib.korsai.json"),
        &[
            "--crate-name",
            "core_lib",
            "--crate-type",
            "lib",
            "--edition",
            "2024",
            "--emit=metadata",
            "-o",
            &core_rmeta_str,
            "crates/core_lib/src/lib.rs",
        ],
    );

    let rsp = out.join("core_lib_test.rsp");
    fs::write(
        &rsp,
        format!(
            "--crate-name\ncore_lib\n--test\n--edition=2024\n--emit=metadata\n-o\n{}\ncrates/core_lib/src/lib.rs\n",
            out.join("core_lib_test.rmeta").display()
        ),
    )
    .unwrap();
    let rsp_arg = format!("@{}", rsp.display());
    run_driver_direct(
        root,
        &core_plan,
        &out.join("core_lib_test.korsai.json"),
        &[&rsp_arg],
    );

    let app_rmeta_str = out.join("app.rmeta").display().to_string();
    let extern_arg = format!("core_lib={core_rmeta_str}");
    let dep_arg = format!("dependency={}", out.display());
    run_driver_direct(
        root,
        &app_plan,
        &out.join("app.korsai.json"),
        &[
            "--crate-name",
            "app",
            "--crate-type",
            "bin",
            "--edition",
            "2024",
            "--emit=metadata",
            "-o",
            &app_rmeta_str,
            "--extern",
            &extern_arg,
            "-L",
            &dep_arg,
            "crates/app/src/main.rs",
        ],
    );

    let manifest = out.join("korsai-manifest.json");
    fs::write(
        &manifest,
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "facts": [
                "bazel-out/bin/core_lib.korsai.json",
                "bazel-out/bin/core_lib_test.korsai.json",
                "bazel-out/bin/app.korsai.json"
            ],
            "workspace": { "workspace_deps": { "app": ["core_lib"] } }
        }))
        .unwrap(),
    )
    .unwrap();
    manifest
}

#[test]
fn non_cargo_driver_and_facts_manifest_end_to_end() {
    let root = scratch("non-cargo-e2e");
    let manifest = extract_non_cargo_manifest(&root);

    let result = korsai::check(&Configuration {
        root: root.clone(),
        facts_manifest: Some(manifest.clone()),
        ..Configuration::default()
    })
    .unwrap();
    assert!(result.partial.is_none());
    assert_eq!(
        result.suppressed, 1,
        "expected inline korsai-ignore to work"
    );
    let found: BTreeSet<String> = result
        .diagnostics
        .iter()
        .map(|d| format!("{} {}", d.lint.name(), d.key))
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "blocking-in-async core_lib::bad_blocking".to_owned(),
            "silent-error app::main".to_owned(),
            "unwired-code core_lib::only_called_by_test".to_owned(),
            "unwired-code core_lib::totally_unused".to_owned(),
        ])
    );
    let test_only_diag = report(&result.diagnostics, "core_lib::only_called_by_test");
    assert!(
        test_only_diag.message.contains("test"),
        "expected `--test` facts to distinguish test-only callers: {}",
        test_only_diag.message
    );

    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_korsai"))
        .current_dir(&root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["check", "--facts-manifest"])
        .arg(&manifest)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(
        cli.status.code(),
        Some(1),
        "expected exit code 1 (findings), stderr: {}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(
        json["findings"].as_array().unwrap().len(),
        result.diagnostics.len()
    );
}

/// Runs `korsai-driver --korsai-discover` the way Buck2's prelude runs clippy, and returns the
/// path of the facts, relative to `root`.
#[cfg(unix)]
fn discover_facts(
    root: &Path,
    name: &str,
    package_dir: &str,
    source: &str,
    args: &[&str],
) -> String {
    let unit = format!("{package_dir}-{source}-{}", args.contains(&"--test"));
    let facts = format!("buck-out/{}.rmeta", unit.replace(['/', '.'], "_"));
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_korsai-driver"))
        .current_dir(root)
        .args(["--korsai-discover", "--korsai-third-party=third-party"])
        .arg(format!("buck-out/srcs/{package_dir}/{source}"))
        .arg(format!("--crate-name={name}"))
        .arg(format!(
            "--remap-path-prefix=buck-out/srcs/{package_dir}/={package_dir}/"
        ))
        .arg(format!("--emit=metadata={facts}"))
        .args(["--edition=2024", "-Ldependency=buck-out/deps"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "korsai-driver failed for {name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    facts
}

/// Compiles the metadata dependents load, as the prelude does with the toolchain's rustc.
#[cfg(unix)]
fn compile_dependency(root: &Path, name: &str, package_dir: &str) -> String {
    let rmeta = format!("buck-out/deps/lib{name}.rmeta");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_korsai-driver"))
        .current_dir(root)
        .arg(format!("buck-out/srcs/{package_dir}/src/lib.rs"))
        .arg(format!("--crate-name={name}"))
        .arg(format!(
            "--remap-path-prefix=buck-out/srcs/{package_dir}/={package_dir}/"
        ))
        .arg(format!("--emit=metadata={rmeta}"))
        .args(["--crate-type=rlib", "--edition=2024"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "compiling {name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    format!("--extern={name}={rmeta}")
}

/// The non-Cargo workspace with test targets and a vendored crate, plus the symlink trees Buck2
/// compiles.
#[cfg(unix)]
fn write_buck2_workspace(root: &Path) {
    write_non_cargo_workspace(root);
    let lib = root.join("crates/core_lib/src/lib.rs");
    let mut source = fs::read_to_string(&lib).unwrap();
    source.push_str("pub fn only_in_dependent_tests() -> u32 { 5 }\n");
    fs::write(&lib, source).unwrap();
    let write = |rel: &str, body: &str| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    };
    write("third-party/vendored/src/lib.rs", "pub fn vendored() {}\n");
    write(
        "crates/app/src/main.rs",
        "mod util;\nfn main() { vendored::vendored(); println!(\"{} {}\", core_lib::used_by_app(), util::shown()); }\n",
    );
    write(
        "crates/app/src/util.rs",
        "pub fn shown() -> u32 { 1 }\npub fn only_in_app_tests() -> u32 { 2 }\n#[cfg(test)]\nmod tests { #[test] fn t() { assert_eq!(super::only_in_app_tests() + core_lib::only_in_dependent_tests(), 7); } }\n",
    );
    write(
        "crates/core_lib/tests/api.rs",
        "#[test]\nfn api() { assert_eq!(core_lib::totally_unused(), 99); }\n",
    );
    // Buck2 compiles a tree of symlinks to the sources.
    fs::create_dir_all(root.join("buck-out/deps")).unwrap();
    fs::create_dir_all(root.join("buck-out/srcs/crates")).unwrap();
    fs::create_dir_all(root.join("buck-out/srcs/third-party")).unwrap();
    for package in ["crates/core_lib", "crates/app", "third-party/vendored"] {
        std::os::unix::fs::symlink(root.join(package), root.join("buck-out/srcs").join(package))
            .unwrap();
    }
}

/// The packages of the items that `facts` refer to.
#[cfg(unix)]
fn referenced_packages(facts: &korsai::wire::CrateFacts) -> BTreeSet<&str> {
    let references = &facts.references;
    references
        .refs
        .iter()
        .filter_map(|reference| references.item(reference))
        .map(|item| item.package.as_str())
        .collect()
}

#[cfg(unix)]
#[test]
fn discovering_driver_finds_own_crates_and_test_targets() {
    let root = scratch("discover");
    write_buck2_workspace(&root);

    let core = compile_dependency(&root, "core_lib", "crates/core_lib");
    let vendored = compile_dependency(&root, "vendored", "third-party/vendored");
    let core_dir = "crates/core_lib";
    let bin = "--crate-type=bin";
    let lib_facts = discover_facts(
        &root,
        "core_lib",
        core_dir,
        "src/lib.rs",
        &["--crate-type=rlib"],
    );
    let app_facts = discover_facts(
        &root,
        "app",
        "crates/app",
        "src/main.rs",
        &[bin, &core, &vendored],
    );
    let tests = [
        discover_facts(
            &root,
            "core_lib_unittest",
            core_dir,
            "src/lib.rs",
            &[bin, "--test"],
        ),
        discover_facts(
            &root,
            "api_test",
            core_dir,
            "tests/api.rs",
            &[bin, "--test", &core],
        ),
        discover_facts(
            &root,
            "core_lib",
            "crates/app",
            "src/main.rs",
            &[bin, "--test", &core, &vendored],
        ),
    ];

    let app: korsai::wire::CrateFacts =
        serde_json::from_slice(&fs::read(root.join(&app_facts)).unwrap()).unwrap();
    assert_eq!(
        referenced_packages(&app),
        BTreeSet::from(["app", "core_lib"])
    );

    let mut facts = vec![serde_json::json!(lib_facts), serde_json::json!(app_facts)];
    facts.extend(
        tests
            .iter()
            .map(|path| serde_json::json!({ "path": path, "test": true })),
    );
    let manifest = root.join("buck-out/korsai-manifest.json");
    fs::write(
        &manifest,
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "facts": facts,
            "workspace": { "workspace_deps": { "app": ["core_lib"] } }
        }))
        .unwrap(),
    )
    .unwrap();
    let result = korsai::check(&Configuration {
        root,
        facts_manifest: Some(manifest),
        ..Configuration::default()
    })
    .unwrap();
    for (key, file) in [
        (
            "core_lib::only_called_by_test",
            "crates/core_lib/src/lib.rs",
        ),
        ("core_lib::totally_unused", "crates/core_lib/src/lib.rs"),
        // The app's tests are a crate named `core_lib` too.
        (
            "core_lib::only_in_dependent_tests",
            "crates/core_lib/src/lib.rs",
        ),
        ("app::util::only_in_app_tests", "crates/app/src/util.rs"),
    ] {
        let found = report(&result.diagnostics, key);
        assert!(
            found.message.contains("only referenced from tests"),
            "{key}: {}",
            found.message
        );
        assert_eq!(
            found.location.as_ref().map(|at| at.file.as_str()),
            Some(file)
        );
    }
}

#[cfg(unix)]
#[test]
fn non_cargo_driver_preserves_relative_paths_in_symlinked_sandbox() {
    let real_repo = scratch("non-cargo-repo");
    let execroot = scratch("non-cargo-sandbox");

    let (_, core_plan, _) = write_non_cargo_workspace(&real_repo);
    fs::create_dir_all(execroot.join("crates/core_lib/src")).unwrap();
    fs::create_dir_all(execroot.join("out")).unwrap();
    std::os::unix::fs::symlink(
        real_repo.join("crates/core_lib/src/lib.rs"),
        execroot.join("crates/core_lib/src/lib.rs"),
    )
    .unwrap();

    let sandbox_facts = execroot.join("out/core_lib.korsai.json");
    let sandbox_rmeta = execroot.join("out/libcore_lib.rmeta").display().to_string();
    run_driver_direct(
        &execroot,
        &core_plan,
        &sandbox_facts,
        &[
            "--crate-name",
            "core_lib",
            "--crate-type",
            "lib",
            "--edition",
            "2024",
            "--emit=metadata",
            "-o",
            &sandbox_rmeta,
            "crates/core_lib/src/lib.rs",
        ],
    );

    let facts: korsai::wire::CrateFacts =
        serde_json::from_slice(&fs::read(&sandbox_facts).unwrap()).unwrap();
    assert_eq!(facts.target_src, "crates/core_lib/src/lib.rs");
    assert!(
        facts
            .items
            .iter()
            .any(|item| item.file.as_deref() == Some("crates/core_lib/src/lib.rs")),
        "expected symlinked source file to stay workspace-relative in facts: {:?}",
        facts.items
    );
}

fn write_per_crate_config_workspace(root: &Path) {
    let write = |rel: &str, body: &str| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    };
    write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/stdlib\", \"crates/legacy\", \"crates/app\"]\nresolver = \"2\"\n",
    );
    write(
        "crates/stdlib/Cargo.toml",
        "[package]\nname = \"demo-stdlib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[package.metadata.korsai]\nignore = [\"bool-literal-argument\"]\n",
    );
    write(
        "crates/stdlib/src/lib.rs",
        concat!(
            "// korsai-ignore-file[bool-literal-argument]: covered by crate config too\n",
            "pub fn builtin_values(include_hidden: bool) -> usize { usize::from(include_hidden) }\n",
            "pub fn silent_in_stdlib() { let _ = std::fs::metadata(\".\"); }\n",
            "pub fn used_only_by_legacy() -> usize { 7 }\n",
        ),
    );
    write(
        "crates/legacy/Cargo.toml",
        "[package]\nname = \"demo-legacy\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ndemo-stdlib = { path = \"../stdlib\" }\n\n[package.metadata.korsai]\nexclude = true\n",
    );
    write(
        "crates/legacy/src/lib.rs",
        "pub fn legacy_entry() -> usize { let _ = std::fs::metadata(\".\"); demo_stdlib::used_only_by_legacy() }\n",
    );
    write(
        "crates/app/Cargo.toml",
        "[package]\nname = \"demo-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ndemo-stdlib = { path = \"../stdlib\" }\ndemo-legacy = { path = \"../legacy\" }\n",
    );
    write(
        "crates/app/src/main.rs",
        concat!(
            "fn local_flag(enabled: bool) -> usize { usize::from(enabled) }\n",
            "fn main() {\n",
            "    let a = demo_stdlib::builtin_values(true);\n",
            "    let b = local_flag(true);\n",
            "    demo_stdlib::silent_in_stdlib();\n",
            "    let c = demo_legacy::legacy_entry();\n",
            "    println!(\"{a} {b} {c}\");\n",
            "}\n",
        ),
    );
}

#[test]
fn per_crate_package_metadata_and_rule_exclusions() {
    use korsai::Lint;
    let root = scratch("per-crate-cfg");
    write_per_crate_config_workspace(&root);

    let cfg = Configuration {
        root: root.clone(),
        only: vec![
            Lint::BoolLiteralArgument,
            Lint::SilentError,
            Lint::UnwiredCode,
        ],
        ..Configuration::default()
    };
    let report = korsai::check(&cfg).unwrap();

    // `bool-literal-argument` is disabled in `demo-stdlib` via member `[package.metadata.korsai]`,
    // but still fires in `demo-app`.
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| d.lint == Lint::BoolLiteralArgument && d.key.contains("builtin_values")),
        "expected bool-literal-argument to be ignored in demo-stdlib: {:?}",
        report.diagnostics
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.lint == Lint::BoolLiteralArgument && d.key.contains("local_flag")),
        "expected bool-literal-argument to still fire in demo-app: {:?}",
        report.diagnostics
    );
    // Other rules (`silent-error`) still fire in `demo-stdlib`.
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.lint == Lint::SilentError && d.key.contains("silent_in_stdlib")),
        "expected silent-error to still fire in demo-stdlib: {:?}",
        report.diagnostics
    );
    // `demo-legacy` has `exclude = true`: no diagnostics inside `crates/legacy/...`, yet its call
    // to `demo_stdlib::used_only_by_legacy` still keeps that function live (no false unwired-code).
    assert!(
        !report.diagnostics.iter().any(|d| {
            d.location
                .as_ref()
                .is_some_and(|loc| loc.file.starts_with("crates/legacy/"))
        }),
        "expected demo-legacy findings to be excluded: {:?}",
        report.diagnostics
    );
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| d.lint == Lint::UnwiredCode && d.key.contains("used_only_by_legacy")),
        "expected excluded crate calls to keep cross-crate callees live: {:?}",
        report.diagnostics
    );
    // The file-level `korsai-ignore-file[bool-literal-argument]` in `demo-stdlib` must not emit a
    // false unused-suppression note while the rule is disabled for that package.
    assert!(
        report.notes.is_empty(),
        "expected no false unused-suppression notes for package-ignored rule: {:?}",
        report.notes
    );

    // Also verify central root `[workspace.metadata.korsai.rules.<rule>]` `exclude_packages`.
    fs::write(
        root.join("Cargo.toml"),
        concat!(
            "[workspace]\n",
            "members = [\"crates/stdlib\", \"crates/legacy\", \"crates/app\"]\n",
            "resolver = \"2\"\n\n",
            "[workspace.metadata.korsai.rules.silent-error]\n",
            "exclude_packages = [\"demo-stdlib\"]\n",
        ),
    )
    .unwrap();
    let report = korsai::check(&cfg).unwrap();
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| d.lint == Lint::SilentError && d.key.contains("silent_in_stdlib")),
        "expected root per-rule exclude_packages to silence silent-error in demo-stdlib: {:?}",
        report.diagnostics
    );
}

const MACRO_LEAK_PROC_MACRO_SRC: &str = r##"
use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn fake_wasm_bindgen(_attr: TokenStream, mut item: TokenStream) -> TokenStream {
    let shim: TokenStream = r#"
        pub async fn __wasm_shim(cell: &std::cell::RefCell<u32>) -> u32 {
            let guard = cell.borrow();
            crate::yield_once().await;
            *guard
        }
        pub fn __wasm_shim_capture(
            cell: &std::cell::RefCell<u32>,
        ) -> impl std::future::Future<Output = u32> + '_ {
            let guard = cell.borrow();
            async move {
                crate::yield_once().await;
                *guard
            }
        }
        pub fn __wasm_spawn_shim() {
            std::thread::spawn(|| -> Result<(), &'static str> { Err("boom") });
        }
    "#
    .parse()
    .unwrap();
    item.extend(shim);
    item
}

#[proc_macro_derive(FakeDerive)]
pub fn fake_derive(_input: TokenStream) -> TokenStream {
    r#"
        impl Derived {
            pub async fn derived_blocking(&self) -> std::io::Result<String> {
                crate::yield_once().await;
                std::fs::read_to_string("derived.txt")
            }
        }
    "#
    .parse()
    .unwrap()
}
"##;

const MACRO_LEAK_APP_SRC: &str = r#"
use std::cell::RefCell;
use std::sync::Mutex;

pub async fn yield_once() {}

pub struct WasmState;

#[bind_macro::fake_wasm_bindgen]
impl WasmState {
    pub async fn clean_method(&self) {
        yield_once().await;
    }

    pub async fn bad_user_guard_under_attr(&self, mu: &Mutex<u32>) -> u32 {
        let guard = mu.lock().unwrap_or_else(|e| e.into_inner());
        yield_once().await;
        *guard
    }

    pub fn bad_user_spawn_under_attr(&self) {
        std::thread::spawn(|| -> Result<(), &'static str> { Err("boom") });
    }
}

macro_rules! gen_macro_held {
    () => {
        pub async fn macro_generated_held(cell: &RefCell<u32>) -> u32 {
            let guard = cell.borrow();
            yield_once().await;
            *guard
        }
    };
}
gen_macro_held!();

macro_rules! my_await {
    ($fut:expr) => {
        $fut.await
    };
}

pub async fn bad_user_guard_across_macro_await(mu: &Mutex<u32>) -> u32 {
    let guard = mu.lock().unwrap_or_else(|e| e.into_inner());
    my_await!(yield_once());
    *guard
}

macro_rules! gen_macro_spawn {
    () => {
        pub fn macro_generated_spawn() {
            std::thread::spawn(|| -> Result<(), &'static str> { Err("boom") });
        }
    };
}
gen_macro_spawn!();

#[derive(bind_macro::FakeDerive)]
pub struct Derived;
"#;

#[test]
fn macro_expanded_guards_tasks_and_derives_do_not_leak_while_user_code_stays_checked() {
    let root = scratch_workspace("macro-expansion-leaks");
    write_ws_file(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"bind-macro\", \"app\"]\nresolver = \"2\"\n",
    );
    write_ws_file(
        &root,
        "bind-macro/Cargo.toml",
        "[package]\nname = \"bind-macro\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n",
    );
    write_ws_file(&root, "bind-macro/src/lib.rs", MACRO_LEAK_PROC_MACRO_SRC);
    write_ws_file(
        &root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nbind-macro = { path = \"../bind-macro\" }\n",
    );
    write_ws_file(&root, "app/src/lib.rs", MACRO_LEAK_APP_SRC);

    let held: BTreeSet<String> = reports(root.clone(), "held-across-await")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        held,
        BTreeSet::from([
            "app::WasmState::bad_user_guard_under_attr:std::sync::MutexGuard".to_owned(),
            "app::bad_user_guard_across_macro_await:std::sync::MutexGuard".to_owned(),
        ])
    );

    let detached: BTreeSet<String> = reports(root.clone(), "detached-fallible-task")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        detached,
        BTreeSet::from(["app::WasmState::bad_user_spawn_under_attr".to_owned()])
    );

    let blocking: BTreeSet<String> = reports(root, "blocking-in-async")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert!(
        blocking.is_empty(),
        "expected external derive macro blocking call not to leak: {blocking:?}"
    );
}

const STRING_POSITION_PANICS_SRC: &str = r#"
const START: usize = 0;

pub fn good_insert_zero(mut out: String) -> String {
    out.push_str("abc");
    out.insert(0, '\'');
    out.insert(START, '"');
    let idx = 0;
    out.insert(idx, ' ');
    out
}

pub fn good_insert_str_zero(mut out: String, prefix: &str) -> String {
    out.insert_str(0, prefix);
    out
}

pub fn good_split_and_truncate_zero(mut out: String) -> (String, String) {
    let head = out.split_off(0);
    let (a, b) = head.split_at(0);
    out.truncate(0);
    (format!("{a}{b}"), out)
}

pub fn good_insert_at_found_boundary(mut out: String) -> String {
    if let Some(pos) = out.find(':') {
        out.insert(pos, ' ');
    }
    if let Some(pos) = out.rfind('/') {
        out.insert_str(pos, "/extra");
    }
    out
}

pub fn bad_insert_nonzero(mut out: String) -> String {
    out.insert(1, 'x');
    out
}

pub fn bad_insert_str_unknown(mut out: String, idx: usize) -> String {
    out.insert_str(idx, "x");
    out
}

pub fn bad_split_off_nonzero(mut out: String) -> String {
    out.split_off(1)
}

pub fn bad_remove_zero(mut out: String) -> char {
    out.remove(0)
}
"#;

#[test]
fn string_zero_and_char_boundary_positions_are_proven_non_panicking() {
    let root = workspace("clean", None);
    fs::write(root.join("src/lib.rs"), STRING_POSITION_PANICS_SRC).unwrap();

    let found: BTreeSet<String> = reports(root, "panic-reachable-from-pub")
        .into_iter()
        .map(|d| d.key)
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "clean::bad_insert_nonzero".to_owned(),
            "clean::bad_insert_str_unknown".to_owned(),
            "clean::bad_remove_zero".to_owned(),
            "clean::bad_split_off_nonzero".to_owned(),
        ])
    );
}
