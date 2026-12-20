use std::sync::{Mutex, RwLock};

pub struct ChildProcess {
    state: u32,
    ignore_error: Mutex<bool>,
    strict_rw: RwLock<bool>,
    ticks: u32,
    pub exposed: Vec<u32>,
}

impl ChildProcess {
    pub fn new() -> Self {
        Self {
            state: 0,
            ignore_error: Mutex::new(false),
            strict_rw: RwLock::new(false),
            ticks: 0,
            exposed: Vec::new(),
        }
    }

    pub fn tick(&mut self) -> u32 {
        self.state = self.state.saturating_add(1);
        self.state
    }

    pub fn ignore_error(&mut self, ignore: bool) -> &mut Self {
        *self.ignore_error.lock().unwrap() = ignore;
        self
    }

    pub fn strict_rw(self, strict: bool) -> Self {
        *self.strict_rw.write().unwrap() = strict;
        self
    }

    pub fn ticks_mut(&mut self) -> &mut u32 {
        &mut self.ticks
    }
}
