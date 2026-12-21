use crate::proc::ChildProcess;

pub fn drive(mut child: ChildProcess) -> u32 {
    child = child.strict_rw(true);
    child.ignore_error(true);
    *child.ticks_mut() += 1;
    child.exposed.push(1);
    child.tick()
}
