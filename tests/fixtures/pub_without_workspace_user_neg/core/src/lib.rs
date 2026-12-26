use std::fmt;

pub struct Engine {
    ticks: u32,
}

#[derive(Debug)]
pub struct Report {
    pub ticks: Ticks,
}

#[derive(Debug)]
pub struct Ticks {
    pub count: u32,
}

impl Engine {
    pub fn new() -> Engine {
        Engine { ticks: 0 }
    }

    pub fn run(&mut self, steps: u32) -> Report {
        self.ticks += steps;
        Report {
            ticks: Ticks { count: self.ticks },
        }
    }

    pub fn limit() -> u32 {
        LIMIT
    }
}

pub const LIMIT: u32 = 10;

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.ticks)
    }
}

mod steps {
    pub struct Step {
        pub size: u32,
    }

    pub fn doubled(step: &Step) -> u32 {
        step.size * 2
    }
}

pub fn stride(size: u32) -> u32 {
    steps::doubled(&steps::Step { size })
}

pub trait Startable {
    fn start(&self) -> u32;
}

pub trait Stoppable {
    fn stop(&self) -> u32;
}

/// The app names it only through the alias `JobRef`.
pub trait Job: Startable + Stoppable {}

impl<T: Startable + Stoppable> Job for T {}

pub type JobRef = Box<dyn Job>;

/// The app gets it only from a trait method.
#[derive(Debug)]
pub struct Reading {
    pub level: u32,
}

pub trait Gauge {
    fn reading(&self) -> Reading;
}

impl Gauge for Engine {
    fn reading(&self) -> Reading {
        Reading { level: self.ticks }
    }
}

/// The app gets it only from a constant.
#[derive(Debug)]
pub struct Bounds {
    pub high: u32,
}

pub const BOUNDS: Bounds = Bounds { high: 9 };

/// The app gets it only through the alias in a field of what `Engine::plan` returns.
pub struct Step {
    pub size: u32,
}

pub type Steps = Vec<Step>;

pub struct Plan {
    pub steps: Steps,
}

impl Engine {
    pub fn plan(&self) -> Plan {
        Plan {
            steps: vec![Step { size: self.ticks }],
        }
    }
}

impl Gauge for Plan {
    fn reading(&self) -> Reading {
        Reading {
            level: self.steps.iter().map(|step| step.size).sum(),
        }
    }
}
