//! Copies that a reference could replace (`found_*`), and copies that are needed (`fine_*`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct Table {
    pub rows: Vec<String>,
    pub keys: Vec<u32>,
    pub width: usize,
}

#[derive(Default)]
pub struct Database {
    tables: HashMap<String, Table>,
    names: Vec<String>,
    schema: Table,
    log: Log,
    current: Option<String>,
    shared: Arc<Vec<String>>,
}

#[derive(Default)]
pub struct Log {
    lines: Vec<String>,
}

impl Log {
    fn save(&mut self, tables: &HashMap<String, Table>, names: &[String]) {
        self.lines.push(format!("{} {}", tables.len(), names.len()));
    }
}

fn show(name: &str) -> usize {
    name.len()
}

fn show_string(name: &String) -> usize {
    name.capacity()
}

fn print(value: impl AsRef<str>) -> usize {
    value.as_ref().len()
}

fn keep(name: String) -> Box<str> {
    name.into_boxed_str()
}

impl Database {
    pub fn found_other_field_changes(&mut self) {
        let tables = self.tables.clone();
        let names = self.names.clone();
        self.log.save(&tables, &names);
    }

    pub fn found_read_through_shared_self(&self) -> usize {
        let names = self.names.clone();
        names.iter().map(|name| name.len()).sum()
    }

    pub fn found_temporary(&self) -> usize {
        show(&self.schema.rows[0].clone())
    }

    pub fn found_in_pattern(&self) -> usize {
        if let Some(current) = self.current.clone() {
            show(&current)
        } else {
            0
        }
    }

    pub fn found_behind_arc(&self) -> usize {
        let names = (*self.shared).clone();
        names.len()
    }

    pub fn found_one_field(&mut self) -> usize {
        let schema = self.schema.clone();
        self.touch();
        schema.keys.len()
    }

    pub fn found_one_field_kept(&self) -> Vec<u32> {
        self.schema.clone().keys
    }

    pub fn fine_two_of_two_fields(&mut self) -> usize {
        let schema = self.schema.clone();
        self.touch();
        schema.keys.len() + schema.rows.len()
    }

    pub fn fine_two_of_three_fields(&mut self) -> usize {
        let schema = self.schema.clone();
        self.touch();
        schema.keys.len() + schema.width
    }

    pub fn fine_struct_base(&self) -> Table {
        Table {
            rows: Vec::new(),
            ..self.schema.clone()
        }
    }

    pub fn fine_self_changes(&mut self) -> usize {
        let names = self.names.clone();
        for name in &names {
            self.touch();
            self.log.lines.push(show(name).to_string());
        }
        names.len()
    }

    pub fn fine_changes_in_the_same_call(&mut self) {
        self.rename(&self.names[0].clone());
    }

    pub fn fine_original_is_replaced(&mut self) -> bool {
        let before = self.names.clone();
        self.names.push(String::new());
        before == self.names
    }

    pub fn fine_kept(&self) -> Box<str> {
        keep(self.names[0].clone())
    }

    pub fn fine_changed(&self) -> usize {
        let mut names = self.names.clone();
        names.sort();
        names.len()
    }

    pub fn fine_returned(&self) -> Vec<String> {
        self.names.clone()
    }

    pub fn fine_shared_handle(&self) -> usize {
        let names = self.shared.clone();
        names.len()
    }

    fn touch(&mut self) {
        self.log.lines.clear();
    }

    fn rename(&mut self, name: &str) {
        self.names.push(name.to_owned());
    }
}

pub fn found_text(name: &str) -> usize {
    let name = name.to_string();
    show(&name) + print(&name)
}

pub fn found_text_in_a_set(names: &HashSet<String>, name: &str) -> bool {
    names.contains(&name.to_string())
}

pub fn found_path(path: &Path) -> bool {
    let path = path.to_path_buf();
    path.exists()
}

pub fn found_slice(numbers: &[u32]) -> u32 {
    let numbers = numbers.to_vec();
    numbers.iter().sum()
}

pub fn found_array(numbers: [u32; 3]) -> u32 {
    let numbers = numbers.to_vec();
    numbers.iter().sum()
}

pub fn found_in_a_loop(prefix: &String, names: &[String]) -> usize {
    let mut count = 0;
    for name in names {
        let start = prefix.clone();
        count += usize::from(name.starts_with(start.as_str()));
    }
    count
}

pub fn found_behind_mut(names: &mut Vec<String>) {
    let snapshot = names.clone();
    let count = snapshot.len();
    names.push(count.to_string());
}

pub async fn found_across_await(names: Vec<String>) -> usize {
    let copy = names.clone();
    pause().await;
    copy.len() + names.len()
}

async fn pause() {}

pub fn fine_needs_a_string(name: &str) -> usize {
    show_string(&name.to_string())
}

/// Implemented for vectors only.
pub trait Put {
    fn put(&self, out: &mut Vec<u8>);
}

impl Put for Vec<u8> {
    fn put(&self, out: &mut Vec<u8>) {
        out.extend(self);
    }
}

fn write<T: Put>(value: &T, out: &mut Vec<u8>) {
    value.put(out);
}

pub fn fine_trait_wants_a_vector(bytes: &[u8], out: &mut Vec<u8>) {
    write(&bytes.to_vec(), out);
}

#[derive(Clone, Default)]
pub struct Effect {
    pub hidden: Option<Box<Effect>>,
    pub level: u32,
    pub time: u32,
}

pub fn found_struct_base(effect: &Effect) -> Effect {
    Effect {
        hidden: None,
        ..effect.clone()
    }
}

pub fn fine_list_wants_a_string(names: &[String], name: &str) -> bool {
    names.contains(&name.to_string())
}

pub fn fine_moved_away(name: String) -> usize {
    let copy = name.clone();
    let kept = keep(name);
    copy.len() + kept.len()
}

pub fn fine_lock_is_released(names: &Mutex<Vec<String>>) -> usize {
    let copy = names.lock().map(|names| names.len()).unwrap_or(0);
    let Ok(guard) = names.lock() else { return copy };
    let list = guard.clone();
    drop(guard);
    list.len()
}

pub fn fine_temporary_guard(names: &RefCell<Vec<String>>) -> usize {
    let list = names.borrow().clone();
    list.len()
}

pub fn fine_loop_variable_moves(paths: Vec<PathBuf>) -> usize {
    let mut last = PathBuf::new();
    let mut count = 0;
    for path in paths {
        let before = last.clone();
        last = path;
        count += before.as_os_str().len();
    }
    count
}

pub fn fine_mutable_borrow_is_alive(table: &mut Table) -> usize {
    let rows = &mut table.rows;
    let first = rows[0].clone();
    rows.push(String::new());
    first.len()
}

/// The copy keeps the count that the original had.
#[derive(Clone, Default)]
pub struct Counter {
    pub names: Vec<String>,
    pub seen: Rc<Cell<u32>>,
    pub hits: Cell<u32>,
}

pub fn fine_snapshot_of_a_cell(counter: &Counter) -> u32 {
    let before = counter.clone();
    counter.hits.set(7);
    before.hits.get()
}

pub fn fine_snapshot_of_cells(cells: &Vec<Cell<u32>>) -> u32 {
    let before = cells.clone();
    cells[0].set(7);
    before[0].get()
}

pub fn fine_snapshot_of_a_map(map: &HashMap<u32, RefCell<String>>) -> usize {
    let before = map.clone();
    map[&0].borrow_mut().push('x');
    before[&0].borrow().len()
}

pub fn fine_snapshot_of_a_box(cell: &Box<Cell<u32>>) -> u32 {
    let before = cell.clone();
    cell.set(1);
    before.get()
}

pub fn found_shared_elements(locks: &Vec<Arc<Mutex<u32>>>) -> usize {
    let copy = locks.clone();
    copy.len()
}

pub fn found_long_expression(names: &HashMap<String, Vec<String>>, first: &str) -> usize {
    let copy = names.get(first).or_else(|| names.get("default")).unwrap_or(&names["none"]).clone();
    copy.len()
}

/// Its copies start empty.
#[derive(Default)]
pub struct Scratch {
    pub lines: Vec<String>,
}

impl Clone for Scratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

pub fn fine_own_clone(scratch: &Scratch) -> usize {
    let empty = scratch.clone();
    empty.lines.len()
}

#[derive(Clone, Default)]
pub struct Page {
    pub scratch: Scratch,
    pub title: String,
}

pub fn fine_own_clone_inside(page: &Page) -> usize {
    let copy = page.clone();
    copy.scratch.lines.len() + copy.title.len()
}

/// Its `Clone` is written by hand, but copies everything.
pub enum Shape {
    Named { name: String, sides: u32 },
    Points(Vec<u32>),
    Empty,
}

impl Clone for Shape {
    fn clone(&self) -> Self {
        match self {
            Self::Named { name, sides } => Self::Named {
                name: name.clone(),
                sides: *sides,
            },
            Self::Points(points) => Self::Points(points.clone()),
            Self::Empty => Self::Empty,
        }
    }
}

pub struct Drawing {
    pub shapes: Vec<Shape>,
    pub title: String,
}

impl Clone for Drawing {
    fn clone(&self) -> Self {
        Self {
            shapes: self.shapes.clone(),
            title: self.title.clone(),
        }
    }
}

pub fn found_faithful_clone(drawing: &Drawing) -> usize {
    let copy = drawing.clone();
    copy.shapes.len() + copy.title.len()
}

/// Its copies forget the hits.
#[derive(Default)]
pub struct Cache {
    pub lines: Vec<String>,
    pub hits: u32,
}

impl Clone for Cache {
    fn clone(&self) -> Self {
        Self {
            lines: self.lines.clone(),
            hits: 0,
        }
    }
}

pub fn fine_clone_resets_a_field(cache: &Cache) -> u32 {
    let copy = cache.clone();
    copy.hits
}

pub fn fine_own_clone_in_a_list(all: &Vec<Scratch>) -> usize {
    let copy = all.clone();
    copy[0].lines.len()
}

pub fn fine_raw_pointer(names: *const Vec<String>) -> usize {
    // SAFETY: the caller passes a valid pointer.
    let copy = unsafe { (*names).clone() };
    copy.len()
}

macro_rules! copied {
    ($value:expr) => {
        $value.clone().len()
    };
}

pub fn fine_in_a_macro(names: &Vec<String>) -> usize {
    copied!(names)
}
