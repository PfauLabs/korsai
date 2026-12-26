use core_lib::{Gauge, JobRef, Startable, Stoppable};

struct Worker;

impl Startable for Worker {
    fn start(&self) -> u32 {
        1
    }
}

impl Stoppable for Worker {
    fn stop(&self) -> u32 {
        0
    }
}

fn run(job: JobRef) -> u32 {
    job.start() + job.stop()
}

fn main() {
    let mut engine = core_lib::Engine::new();
    let report = engine.run(3);
    println!("{engine} {report:?} {}", core_lib::stride(2));
    let plan = engine.plan();
    println!("{:?} {:?} {:?}", engine.reading(), plan.reading(), core_lib::BOUNDS);
    println!("{} {}", run(Box::new(Worker)), plan.steps.len());
}
