pub struct Engine {
    ticks: u32,
}

impl Engine {
    pub fn new() -> Engine {
        Engine { ticks: 0 }
    }

    pub fn run(&mut self, steps: u32) -> u32 {
        for _ in 0..steps {
            self.advance();
        }
        scale(self.ticks) + latest(&vec![Sample { level: 1 }])
    }

    pub fn advance(&mut self) {
        self.ticks += 1;
    }
}

pub fn scale(ticks: u32) -> u32 {
    ticks * 2
}

/// Only the library uses the alias, so it does not count for `Sample`.
pub struct Sample {
    pub level: u32,
}

pub type Samples = Vec<Sample>;

fn latest(samples: &Samples) -> u32 {
    samples.last().map_or(0, |sample| sample.level)
}
