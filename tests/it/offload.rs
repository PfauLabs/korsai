//! `blocking-in-async` and the functions of a workspace that move work off the executor.

use std::collections::BTreeSet;

use super::{reports, scratch, write_files};

const POOL: &str = "
use std::future::Future;
use std::pin::Pin;
use std::thread;

pub type Job = Box<dyn FnOnce() + Send + 'static>;

pub struct Pool {
    pub name: String,
}

impl Pool {
    pub fn run(&self, urgent: bool, work: impl FnOnce() + Send + 'static) {
        let builder = thread::Builder::new().name(self.name.clone());
        let started = builder.spawn(move || {
            if urgent {
                thread::yield_now();
            }
            work();
        });
        drop(started);
    }

    pub fn run_boxed(&self, job: Job) {
        self.run(false, job);
    }
}

/// Only reaches a thread through `Pool`, in a closure of its own.
pub fn detached(pool: &Pool, work: fn()) {
    pool.run(true, move || work());
}

/// The body of an `async fn` first moves its parameters into bindings of its own.
pub async fn blocking(work: impl FnOnce() + Send + 'static) {
    let task = work;
    thread::spawn(task);
}

pub fn drive(future: Pin<Box<dyn Future<Output = ()> + Send>>) {
    thread::spawn(move || poll(future));
}

fn poll(future: Pin<Box<dyn Future<Output = ()> + Send>>) {
    drop(future);
}

pub fn inline(work: impl FnOnce()) {
    work();
}

/// Runs it here when there is no thread to spare.
pub fn sometimes(spare: bool, work: impl FnOnce() + Send + 'static) {
    if spare {
        thread::spawn(work);
    } else {
        work();
    }
}

/// Runs it here to get what the thread runs.
pub fn eager(work: impl FnOnce() -> fn()) {
    thread::spawn(work());
}

pub struct Inline;

impl Inline {
    /// Not the `new` of a box.
    #[allow(clippy::new_ret_no_self)]
    pub fn new(work: impl FnOnce()) -> Job {
        work();
        Box::new(|| {})
    }
}

/// Never reaches a thread.
pub fn around(work: impl FnOnce(), again: bool) {
    back(work, again);
}

fn back(work: impl FnOnce(), again: bool) {
    around(work, again);
}

/// Another implementation can run it here.
pub trait Runner {
    fn start(&self, work: impl FnOnce() + Send + 'static) {
        thread::spawn(work);
    }
}
";

const APP: &str = r#"
use pool::{Inline, Pool, Runner};

pub struct Service;

fn load() {
    drop(std::fs::read("users.txt"));
}

pub async fn on_a_named_thread(pool: &Pool) {
    pool.run(true, || drop(std::fs::read("users.txt")));
}

pub async fn boxed(pool: &Pool) {
    pool.run_boxed(Box::new(|| drop(std::fs::read("users.txt"))));
}

pub async fn a_function(pool: &Pool) {
    pool::detached(pool, load);
}

pub async fn calls_a_function(pool: &Pool) {
    pool.run(true, || {
        load();
    });
}

pub async fn through_async() {
    pool::blocking(|| drop(std::fs::read("users.txt"))).await;
}

pub async fn a_future() {
    pool::drive(Box::pin(async { drop(std::fs::read("users.txt")) }));
}

pub async fn beside_an_item(pool: &Pool) {
    pool.run(true, || {
        fn helper() {}
        helper();
        drop(std::fs::read("users.txt"));
    });
}

pub async fn bad_inline() {
    pool::inline(|| drop(std::fs::read("users.txt")));
}

pub async fn bad_inline_function() {
    pool::inline(load);
}

pub async fn bad_sometimes() {
    pool::sometimes(false, || drop(std::fs::read("users.txt")));
}

pub async fn bad_cycle() {
    pool::around(|| drop(std::fs::read("users.txt")), false);
}

pub async fn bad_trait(runner: &impl Runner) {
    runner.start(|| drop(std::fs::read("users.txt")));
}

pub async fn bad_eager() {
    pool::eager(|| {
        drop(std::fs::read("users.txt"));
        load
    });
}

pub async fn bad_constructor(pool: &Pool) {
    pool.run_boxed(Inline::new(|| drop(std::fs::read("users.txt"))));
}

#[rustfmt::skip]
pub async fn bad_on_one_line(pool: &Pool) {
    pool.run(true, || { load(); }); load();
}

/// The method runs where it is awaited.
pub async fn bad_item_in_a_closure(pool: &Pool) {
    pool.run(true, || {
        impl Service {
            pub async fn read(&self) {
                drop(std::fs::read("users.txt"));
            }
        }
    });
    Service.read().await;
}

pub async fn bad_argument(pool: &Pool) {
    pool.run(std::fs::exists("urgent").is_ok(), || {});
}
"#;

#[test]
fn work_handed_to_a_function_that_offloads_it_does_not_block() {
    let root = scratch("offload-own");
    write_files(
        &root,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"pool\", \"app\"]\nresolver = \"2\"\n",
            ),
            (
                "pool/Cargo.toml",
                "[package]\nname = \"pool\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("pool/src/lib.rs", POOL),
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\npool = { path = \"../pool\" }\n",
            ),
            ("app/src/lib.rs", APP),
        ],
    );
    let found: BTreeSet<String> = reports(root, "blocking-in-async")
        .into_iter()
        .map(|report| report.key)
        .collect();
    let expected = [
        "app::bad_argument",
        "app::bad_constructor",
        "app::bad_cycle",
        "app::bad_eager",
        "app::bad_inline",
        "app::bad_inline_function",
        "app::bad_item_in_a_closure",
        "app::bad_on_one_line",
        "app::bad_sometimes",
        "app::bad_trait",
    ];
    assert_eq!(found, expected.map(str::to_owned).into());
}
