// Values whose drop another copy would run at another time.
use std::cell::RefCell;

fn sum(a: usize, b: usize) -> usize {
    a * 3 + b
}

// the braces end the first borrow before the second starts
fn braced(c: &RefCell<Vec<u8>>) -> usize {
    let n = sum({ c.borrow().len() }, {
        c.borrow_mut().push(1);
        0
    });
    if n > 3 { n * 2 } else { n + 5 }
}

fn bare(c: &RefCell<Vec<u8>>) -> usize {
    let n = sum(c.borrow().len(), {
        c.borrow_mut().push(1);
        0
    });
    if n > 3 { n * 2 } else { n + 5 }
}

pub enum State {
    Ready,
    Off,
}

impl Drop for State {
    fn drop(&mut self) {
        println!("state");
    }
}

fn state(on: bool) -> State {
    if on { State::Ready } else { State::Off }
}

// an `if let` drops the state before the `else`, a `match` after it
fn state_if(n: u32) -> u32 {
    let m = n * 7 + 1;
    if let State::Ready = state(n > 4) {
        println!("ready {m}");
        m + 1
    } else {
        println!("off {m}");
        m * 2
    }
}

fn state_match(n: u32) -> u32 {
    let m = n * 7 + 1;
    match state(n > 4) {
        State::Ready => {
            println!("ready {m}");
            m + 1
        }
        _ => {
            println!("off {m}");
            m * 2
        }
    }
}

#[derive(Clone)]
pub struct Lease(u32);

impl Lease {
    fn ready(&self) -> Option<u32> {
        (self.0 > 9).then_some(self.0)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        println!("lease");
    }
}

fn lease(n: u32) -> Lease {
    Lease(n)
}

// a value that can be cloned can say something at its end too
fn lease_if(n: u32) -> u32 {
    let m = n * 7 + 1;
    if let Some(by) = lease(n).ready() {
        println!("got {m}");
        m + by
    } else {
        println!("none {m}");
        m * 2
    }
}

fn lease_match(n: u32) -> u32 {
    let m = n * 7 + 1;
    match lease(n).ready() {
        Some(by) => {
            println!("got {m}");
            m + by
        }
        _ => {
            println!("none {m}");
            m * 2
        }
    }
}
