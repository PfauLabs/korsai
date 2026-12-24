//! Functions that take a value they only read (`found_*`), and those that need it (`fine_*`).

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone, Default)]
struct Settings {
    names: Vec<String>,
    root: PathBuf,
}

fn found_text(count: usize, name: String) -> usize {
    name.len() + count
}

fn found_list(names: Vec<String>) -> usize {
    names.iter().map(String::len).sum()
}

fn found_needs_the_vector(names: Vec<String>) -> usize {
    capacity(&names)
}

fn capacity(names: &Vec<String>) -> usize {
    names.capacity()
}

fn found_option(name: Option<String>) -> usize {
    name.as_deref().map_or(0, str::len)
}

fn found_path(path: PathBuf) -> bool {
    path.exists()
}

fn found_struct(settings: Settings) -> usize {
    settings.names.len() + settings.root.as_os_str().len()
}

impl Settings {
    fn found_method(&self, prefix: String) -> bool {
        self.names.iter().any(|name| name.starts_with(&prefix))
    }
}

fn fine_kept(name: String, names: &mut Vec<String>) {
    names.push(name);
}

fn fine_changed(mut names: Vec<String>) -> usize {
    names.sort();
    names.len()
}

/// Every caller has a value to give away.
fn fine_nobody_copies(name: String) -> usize {
    name.len()
}

/// `map` below needs this signature.
fn fine_used_as_a_value(name: String) -> usize {
    name.len()
}

async fn pause() {}

async fn found_async(name: String) -> usize {
    pause().await;
    name.len()
}

async fn found_async_list(count: usize, names: Vec<String>) -> usize {
    names.len() + count
}

/// A pattern has no name to give the reference.
async fn fine_async_pattern(count: usize, (name, _): (String, u32)) -> usize {
    pause().await;
    name.len() + count
}

/// The caller hands the future on, which must not borrow then.
async fn fine_async_spawned(name: String) -> usize {
    name.len()
}

fn spawn(future: impl Future<Output = usize> + 'static) {
    drop(future);
}

/// Awaited in one place, but another needs a future that borrows nothing.
async fn fine_async_spawned_elsewhere(name: String) -> usize {
    name.len()
}

async fn fine_async_converted(name: String) -> usize {
    name.len()
}

/// The original changes between the call and its `.await`.
async fn fine_async_original_changes(name: String) -> usize {
    pause().await;
    name.len()
}

async fn fine_async_kept(name: String, names: &mut Vec<String>) {
    pause().await;
    names.push(name);
}

/// The iterator would hold on to a reference.
async fn fine_async_returns_an_iterator(names: Vec<String>) -> impl Iterator<Item = usize> {
    let lengths: Vec<usize> = names.iter().map(String::len).collect();
    lengths.into_iter()
}

/// A reference to an `Rc` cannot go to another thread, but neither could the `Rc`.
async fn fine_async_not_sync(names: Vec<Rc<String>>) -> usize {
    pause().await;
    names.len()
}

impl Settings {
    async fn found_async_method(&self, prefix: String) -> usize {
        pause().await;
        self.names.len() + prefix.len()
    }

    async fn fine_async_changes_self(&mut self, name: String) {
        pause().await;
        self.names.push(format!("{name}!"));
    }
}

async fn wait_for_all(mut settings: Settings, names: Vec<String>) -> usize {
    let mut first = names.concat();
    let mut total = found_async(first.clone()).await;
    total += found_async_list(1, names.clone()).await;
    let pair = (first.clone(), 1);
    total += fine_async_pattern(1, pair.clone()).await + pair.0.len();
    total += settings.found_async_method(first.clone()).await;
    settings
        .fine_async_changes_self(settings.names[0].clone())
        .await;
    spawn(fine_async_spawned(first.clone()));
    total += fine_async_spawned_elsewhere(first.clone()).await;
    spawn(fine_async_spawned_elsewhere(String::from("a")));
    spawn(IntoFuture::into_future(fine_async_converted(first.clone())));
    let later = fine_async_original_changes(first.clone());
    first.push('!');
    total += later.await;
    let mut kept = Vec::new();
    fine_async_kept(first.clone(), &mut kept).await;
    total += fine_async_returns_an_iterator(names.clone()).await.count();
    let shared = vec![Rc::new(first.clone())];
    total + fine_async_not_sync(shared.clone()).await + shared.len() + kept.len()
}

async fn fine_async(name: String) -> usize {
    name.len()
}

/// The callers change the original in the same call.
fn fine_call_changes_the_original(name: String, names: &mut Vec<String>) {
    names.push(format!("{name}!"));
}

/// The caller changes its copy first.
fn fine_copy_is_changed(path: Vec<u32>) -> u32 {
    path.iter().sum()
}

/// The iterator would hold on to a reference.
fn fine_returns_an_iterator(names: Vec<String>) -> impl Iterator<Item = usize> {
    let lengths: Vec<usize> = names.iter().map(String::len).collect();
    lengths.into_iter()
}

fn fine_cells(cells: Vec<Cell<u32>>) -> usize {
    cells.len()
}

trait Show {
    fn fine_trait(&self, name: String) -> usize;
}

impl Show for Settings {
    fn fine_trait(&self, name: String) -> usize {
        name.len() + self.names.len()
    }
}

fn main() {
    let settings = Settings::default();
    let mut names = settings.names.clone();
    names.push(String::from("a"));
    let first = &names[0];
    let mut total = found_text(1, first.clone()) + found_text(2, "b".to_string());
    total += found_text(3, format!("{total}"));
    total += found_list(names.clone()) + found_needs_the_vector(names.clone());
    let by_name: HashMap<u32, String> = HashMap::from([(1, first.clone())]);
    total += found_option(by_name.get(&1).cloned());
    let option = Some(first.clone());
    total += found_option(option.clone());
    total += usize::from(found_path(settings.root.clone()));
    total += found_struct(settings.clone());
    total += usize::from(settings.found_method(first.clone()));
    total += fine_changed(names.clone());
    total += fine_nobody_copies(String::from("c"));
    total += fine_used_as_a_value(first.clone());
    total += names
        .clone()
        .into_iter()
        .map(fine_used_as_a_value)
        .sum::<usize>();
    total += settings.fine_trait(first.clone());
    let numbers = vec![1, 2];
    let mut more = numbers.clone();
    more.push(3);
    total += (fine_copy_is_changed(more) + numbers[0]) as usize;
    total += fine_returns_an_iterator(names.clone()).count();
    let cells = vec![Cell::new(1)];
    total += fine_cells(cells.clone()) + cells.len();
    let future = fine_async(first.clone());
    drop(future);
    drop(wait_for_all(settings.clone(), names.clone()));
    let mut kept = Vec::new();
    fine_kept(first.clone(), &mut kept);
    fine_call_changes_the_original(kept[0].clone(), &mut kept);
    println!("{total} {} {}", option.is_some(), names.len());
}
