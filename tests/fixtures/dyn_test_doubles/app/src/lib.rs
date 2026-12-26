//! Every trait has two implementations here, and production code fills its `dyn` field with
//! one of them. What fills the field in test code decides.

/// `tests/app.rs` fills the field with `FakeStore`: no finding.
pub trait Store {
    fn load(&self) -> usize;
}

pub struct HttpStore {
    pub url: String,
}

impl Store for HttpStore {
    fn load(&self) -> usize {
        self.url.len()
    }
}

pub struct FakeStore {
    pub items: usize,
}

impl Store for FakeStore {
    fn load(&self) -> usize {
        self.items
    }
}

/// The test module below fills the field with `FixedClock`: no finding.
pub trait Clock {
    fn now(&self) -> usize;
}

pub struct SystemClock {
    pub offset: usize,
}

impl Clock for SystemClock {
    fn now(&self) -> usize {
        self.offset + 1
    }
}

pub struct FixedClock {
    pub at: usize,
}

impl Clock for FixedClock {
    fn now(&self) -> usize {
        self.at
    }
}

/// `tests/app.rs` fills the field with `NoMail`, which has no fields: no finding.
pub trait Mailer {
    fn send(&self, text: &str) -> bool;
}

pub struct SmtpMailer {
    pub host: String,
}

impl Mailer for SmtpMailer {
    fn send(&self, text: &str) -> bool {
        self.host.len() > text.len()
    }
}

pub struct NoMail;

impl Mailer for NoMail {
    fn send(&self, _text: &str) -> bool {
        true
    }
}

/// `tests/app.rs` fills the field with `VecQueue` through a generic helper: no finding.
pub trait Queue {
    fn depth(&self) -> usize;
}

pub struct RemoteQueue {
    pub name: String,
}

impl Queue for RemoteQueue {
    fn depth(&self) -> usize {
        self.name.len()
    }
}

pub struct VecQueue {
    pub jobs: Vec<u32>,
}

impl Queue for VecQueue {
    fn depth(&self) -> usize {
        self.jobs.len()
    }
}

/// The crate `support`, a dev-dependency, fills the field with `FakeIndex`: no finding.
pub trait Index {
    fn hits(&self) -> usize;
}

pub struct DiskIndex {
    pub path: String,
}

impl Index for DiskIndex {
    fn hits(&self) -> usize {
        self.path.len()
    }
}

pub struct FakeIndex {
    pub found: usize,
}

impl Index for FakeIndex {
    fn hits(&self) -> usize {
        self.found
    }
}

/// `tests/app.rs` fills the field with `PagePrinter` too and calls `LinePrinter` directly:
/// a finding.
pub trait Printer {
    fn print(&self) -> usize;
}

pub struct PagePrinter {
    pub pages: usize,
}

impl Printer for PagePrinter {
    fn print(&self) -> usize {
        self.pages
    }
}

pub struct LinePrinter {
    pub lines: usize,
}

impl Printer for LinePrinter {
    fn print(&self) -> usize {
        self.lines
    }
}

pub struct App {
    pub store: Box<dyn Store + Send + Sync>,
    pub clock: Box<dyn Clock>,
    pub mailer: Box<dyn Mailer>,
    pub queue: Box<dyn Queue>,
    pub index: Box<dyn Index>,
    pub printer: Box<dyn Printer>,
}

impl App {
    pub fn new(name: &str) -> Self {
        App {
            store: Box::new(HttpStore { url: name.to_owned() }),
            clock: Box::new(SystemClock { offset: name.len() }),
            mailer: Box::new(SmtpMailer { host: name.to_owned() }),
            queue: Box::new(RemoteQueue { name: name.to_owned() }),
            index: Box::new(DiskIndex { path: name.to_owned() }),
            printer: Box::new(PagePrinter { pages: name.len() }),
        }
    }

    pub fn total(&self) -> usize {
        let sent = usize::from(self.mailer.send("total"));
        self.store.load()
            + self.clock.now()
            + sent
            + self.queue.depth()
            + self.index.hits()
            + self.printer.print()
    }
}

#[cfg(test)]
mod tests {
    use super::{App, FixedClock};

    #[test]
    fn takes_the_time_of_the_clock() {
        let mut app = App::new("");
        app.clock = Box::new(FixedClock { at: 7 });
        assert_eq!(app.clock.now(), 7);
    }
}
