//! Which design change fits the lock of a poisoned-lock finding. The analysis of the code
//! under every guard of the lock selects one of four rows, or proves that nothing can panic
//! there. An `unwrap` of such a lock is not reported.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::facts::{FileId, ItemId, LockSection, PanicKind, PanicSite, Program};
use crate::wire::{CanonicalKey, WireLock, WireLockData};

use super::when_it_panics;
use crate::lints::report::{counted, item_display, subject};

/// The widest word that one atomic operation changes.
const ATOMIC_BITS: u64 = 64;

type SiteKey = (FileId, u32, u32, (u32, u32), Option<ItemId>);

fn key_of(site: &PanicSite) -> SiteKey {
    (site.file, site.line, site.column, site.end, site.holder)
}

/// A panic that runs under the guard of a lock.
pub struct Panicking {
    pub holder: String,
    pub at: String,
    pub reason: String,
    pub through: Option<String>,
}

enum Under {
    Panics(Panicking),
    Unclear { reason: String, at: String },
}

pub enum Row {
    Panics(Panicking),
    Atomic { fields: Vec<String> },
    Overflow { at: String },
    Undecided { reason: String, at: String },
}

impl Row {
    /// The advice.
    pub fn fix(&self) -> String {
        match self {
            Self::Panics(found) => {
                let through = found.through.as_ref().map_or_else(String::new, |callee| {
                    format!(" in `{callee}`, which it calls")
                });
                format!(
                    "`{}` has a panic the compiler does not rule out while it holds this lock (`{}`, {}{through}); make the critical section unable to panic: check the input before you take the lock, let that code return an error instead of panicking, and send or notify after the guard drops; `expect` on the lock result can stay",
                    found.holder, found.at, found.reason
                )
            }
            Self::Atomic { fields } if let [field] = fields.as_slice() => format!(
                "this lock is not necessary: every holder only reads and writes {field}; keep it in an atomic, so that one atomic operation replaces each critical section"
            ),
            Self::Atomic { fields } => format!(
                "this lock is not necessary: every holder only reads and writes {}; pack them into one atomic word and change it with `fetch_update`, so that one atomic operation replaces each critical section",
                fields.join(", ")
            ),
            Self::Overflow { at } => format!(
                "only arithmetic that overflows can panic under this lock (`{at}`); say there what an overflow does, with a `checked_*`, `saturating_*` or `wrapping_*` method, and this `unwrap` or `expect` can stay"
            ),
            Self::Undecided { reason, at } => {
                format!("korsai cannot see all code under this lock: {reason} at `{at}`")
            }
        }
    }

    /// Whether the row has no design change to name.
    pub fn is_undecided(&self) -> bool {
        matches!(self, Self::Undecided { .. })
    }

    fn outcome(&self) -> String {
        match self {
            Self::Panics(found) => format!("a panic can run under the guard at `{}`", found.at),
            Self::Atomic { .. } => {
                "no section can panic, and the guarded data is scalars of at most 64 bits"
                    .to_owned()
            }
            Self::Overflow { at } => {
                format!("no section can panic, except where arithmetic overflows at `{at}`")
            }
            Self::Undecided { reason, at } => format!("undecided, {reason} at `{at}`"),
        }
    }
}

/// What the analysis selects for one lock, for the sites that take it.
pub struct Selected {
    pub label: String,
    pub row: Row,
    pub sections: usize,
}

impl Selected {
    pub fn evidence(&self) -> String {
        format!(
            "{}: {}; {}",
            self.label,
            counted(self.sections, "critical section"),
            self.row.outcome()
        )
    }
}

#[derive(Default)]
pub struct Locks {
    by_site: HashMap<SiteKey, Selected>,
    /// Sites whose lock no holder can poison.
    proven: HashSet<SiteKey>,
}

impl Locks {
    pub fn build(program: &Program, callees: &HashMap<ItemId, Vec<ItemId>>) -> Self {
        let poisoned: HashSet<SiteKey> = program
            .panic_sites
            .iter()
            .filter(|site| site.kind == PanicKind::Poisoned && site.macro_body.is_none())
            .map(key_of)
            .collect();
        if poisoned.is_empty() || program.lock_sections.is_empty() {
            return Self::default();
        }
        let mut shared: BTreeMap<&CanonicalKey, Vec<&LockSection>> = BTreeMap::new();
        for section in &program.lock_sections {
            if let WireLock::Field { field, .. } = &section.lock {
                shared.entry(field).or_default().push(section);
            }
        }
        let finder = Finder::new(program, callees);
        let mut by_site = HashMap::new();
        let mut proven = HashSet::new();
        for section in &program.lock_sections {
            let Some(at) = section.unwrapped_at else {
                continue;
            };
            let key = (section.file, at.line, at.column, at.end, section.holder);
            if !poisoned.contains(&key) {
                continue;
            }
            let (label, row, sections) = match &section.lock {
                WireLock::Field { field, name, data } => {
                    let sections = shared.get(field).map_or(&[][..], Vec::as_slice);
                    (
                        format!("lock `{name}`"),
                        finder.row(sections, Some(data)),
                        sections.len(),
                    )
                }
                WireLock::Opaque { .. } => (
                    format!("the lock taken at `{}`", place(program, section)),
                    finder.row(&[section], None),
                    1,
                ),
            };
            let twice = proven.remove(&key);
            match by_site.entry(key) {
                Entry::Vacant(slot) if !twice => match row {
                    Some(row) => {
                        slot.insert(Selected {
                            label,
                            row,
                            sections,
                        });
                    }
                    None => {
                        proven.insert(key);
                    }
                },
                slot => {
                    slot.insert_entry(Selected {
                        label: "two lock acquisitions".to_owned(),
                        row: Row::Undecided {
                            reason:
                                "two lock acquisitions are written at one place, such as in a macro"
                                    .to_owned(),
                            at: place(program, section),
                        },
                        sections: 2,
                    });
                }
            }
        }
        Self { by_site, proven }
    }

    /// Whether nothing under the lock of `site` can panic, so that it is never poisoned.
    pub fn proves(&self, site: &PanicSite) -> bool {
        self.proven.contains(&key_of(site))
    }

    pub fn selected(&self, site: &PanicSite) -> Option<&Selected> {
        self.by_site.get(&key_of(site))
    }
}

fn place(program: &Program, section: &LockSection) -> String {
    let path = program
        .file(section.file)
        .map_or("?", |file| file.path.as_str());
    format!("{path}:{}", section.line)
}

struct Finder<'p> {
    program: &'p Program,
    callees: &'p HashMap<ItemId, Vec<ItemId>>,
    by_holder: HashMap<ItemId, Vec<&'p PanicSite>>,
    by_file: HashMap<FileId, Vec<&'p PanicSite>>,
}

impl<'p> Finder<'p> {
    fn new(program: &'p Program, callees: &'p HashMap<ItemId, Vec<ItemId>>) -> Self {
        let mut by_holder: HashMap<ItemId, Vec<&PanicSite>> = HashMap::new();
        let mut by_file: HashMap<FileId, Vec<&PanicSite>> = HashMap::new();
        for site in program
            .panic_sites
            .iter()
            .filter(|site| site.kind != PanicKind::Poisoned)
        {
            if let Some(holder) = site.holder {
                by_holder.entry(holder).or_default().push(site);
            }
            by_file.entry(site.file).or_default().push(site);
        }
        Finder {
            program,
            callees,
            by_holder,
            by_file,
        }
    }

    /// The design change for the lock of `sections`, or `None` when nothing under it can panic.
    fn row(&self, sections: &[&LockSection], data: Option<&WireLockData>) -> Option<Row> {
        let program = self.program;
        let mut panicking: Vec<(String, u32, u32, Panicking)> = Vec::new();
        let mut unclear: Vec<(String, u32, u32, String, String)> = Vec::new();
        for section in sections.iter().filter(|_| data.is_some()) {
            let Some(path) = program.file(section.file).map(|file| file.path.clone()) else {
                continue;
            };
            match self.panic_under(section) {
                Some(Under::Panics(found)) => {
                    panicking.push((path, section.line, section.column, found));
                }
                Some(Under::Unclear { reason, at }) if section.blocker.is_none() => {
                    unclear.push((path, section.line, section.column, reason, at));
                }
                Some(Under::Unclear { .. }) | None => {}
            }
        }
        panicking.sort_by(|a, b| (&a.0, a.1, a.2).cmp(&(&b.0, b.1, b.2)));
        if let Some((_, _, _, found)) = panicking.into_iter().next() {
            return Some(Row::Panics(found));
        }
        let mut undecided: Vec<(String, u32, u32, String, String)> = sections
            .iter()
            .filter_map(|section| {
                let path = program.file(section.file)?.path.clone();
                let (reason, at) = match (&section.lock, &section.blocker) {
                    (WireLock::Opaque { reason }, _) => (reason.clone(), place(program, section)),
                    (WireLock::Field { .. }, Some((reason, at))) => (reason.clone(), at.clone()),
                    (WireLock::Field { .. }, None) => return None,
                };
                Some((path, section.line, section.column, reason, at))
            })
            .collect();
        undecided.extend(unclear);
        undecided.sort();
        if let Some((_, _, _, reason, at)) = undecided.into_iter().next() {
            return Some(Row::Undecided { reason, at });
        }
        let Some(data) = data else {
            return Some(Row::Undecided {
                reason: "the lock has no identity".to_owned(),
                at: sections
                    .first()
                    .map_or_else(String::new, |section| place(program, section)),
            });
        };
        match &data.scalars {
            Some(scalars)
                if scalars
                    .iter()
                    .map(|scalar| u64::from(scalar.bits))
                    .sum::<u64>()
                    <= ATOMIC_BITS =>
            {
                Some(Row::Atomic {
                    fields: scalars
                        .iter()
                        .map(|scalar| {
                            if scalar.name == "the value" {
                                "the value".to_owned()
                            } else {
                                format!("`{}`", scalar.name)
                            }
                        })
                        .collect(),
                })
            }
            _ => sections
                .iter()
                .filter_map(|section| section.overflow.as_ref())
                .min()
                .map(|at| Row::Overflow { at: at.clone() }),
        }
    }

    /// A panic that runs while the guard of `section` is live: in its code, or in a
    /// function that code calls, directly or through other functions.
    fn panic_under(&self, section: &LockSection) -> Option<Under> {
        let holder = subject(self.program, section.file, section.holder)?;
        let mut unclear: Option<Under> = None;
        let in_scope: Vec<&PanicSite> = section
            .scope
            .and_then(|scope| {
                Some(
                    self.by_file
                        .get(&section.file)?
                        .iter()
                        .filter(|site| {
                            site.holder == section.holder
                                && (site.line, site.column) >= (scope.line, scope.column)
                                && site.end <= scope.end
                        })
                        .copied()
                        .collect(),
                )
            })
            .unwrap_or_default();
        let nested = |site: &PanicSite| {
            section.scope.is_some_and(|scope| {
                site.closure.is_some_and(|closure| {
                    (closure.line, closure.column) >= (scope.line, scope.column)
                        && closure.end <= scope.end
                })
            })
        };
        if let Some(site) = in_scope
            .iter()
            .filter(|site| !nested(site) && site.macro_body.is_none())
            .min_by_key(|site| (site.line, site.column))
        {
            return Some(Under::Panics(self.panicking(holder, site, None)));
        }
        if let Some(site) = in_scope
            .iter()
            .min_by_key(|site| (site.file, site.line, site.column))
        {
            unclear = Some(self.unclear(site));
        }
        let mut seen: HashSet<ItemId> = HashSet::new();
        let mut queue: VecDeque<ItemId> = VecDeque::new();
        for &callee in &section.callees {
            if seen.insert(callee) {
                queue.push_back(callee);
            }
        }
        let mut best: Option<&PanicSite> = None;
        while !queue.is_empty() && best.is_none() {
            let mut reached: Vec<&PanicSite> = Vec::new();
            let mut hidden: Vec<&PanicSite> = Vec::new();
            for _ in 0..queue.len() {
                let Some(current) = queue.pop_front() else {
                    break;
                };
                for &site in self.by_holder.get(&current).into_iter().flatten() {
                    if site.closure.is_some() || site.macro_body.is_some() {
                        hidden.push(site);
                    } else {
                        reached.push(site);
                    }
                }
                for &next in self.callees.get(&current).into_iter().flatten() {
                    if seen.insert(next) {
                        queue.push_back(next);
                    }
                }
            }
            if let Some(site) = reached
                .into_iter()
                .min_by_key(|site| (site.file, site.line, site.column))
            {
                best = Some(site);
            } else if unclear.is_none()
                && let Some(site) = hidden
                    .into_iter()
                    .min_by_key(|site| (site.file, site.line, site.column))
            {
                unclear = Some(self.unclear(site));
            }
        }
        let Some(site) = best else {
            return unclear;
        };
        let through = site
            .holder
            .and_then(|holder| item_display(self.program, holder));
        Some(Under::Panics(self.panicking(holder, site, through)))
    }

    fn unclear(&self, site: &PanicSite) -> Under {
        let path = self
            .program
            .file(site.file)
            .map_or("?", |file| file.path.as_str());
        Under::Unclear {
            reason: if site.closure.is_some() {
                "a closure under the guard holds a panic that may run after the guard drops"
            } else {
                "a macro body under the guard holds a panic that korsai cannot place"
            }
            .to_owned(),
            at: format!("{path}:{}", site.line),
        }
    }

    fn panicking(&self, holder: String, site: &PanicSite, through: Option<String>) -> Panicking {
        let path = self
            .program
            .file(site.file)
            .map_or("?", |file| file.path.as_str());
        Panicking {
            holder,
            at: format!("{path}:{}", site.line),
            reason: format!("`{}` {}", site.call, when_it_panics(site)),
            through,
        }
    }
}
