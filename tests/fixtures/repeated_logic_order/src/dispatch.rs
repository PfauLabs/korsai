// Calls of a trait's method that surely, or not surely, run the default.
pub trait Pack {
    fn parts(&self) -> Vec<String>;
    fn full(&self) -> String {
        let mut t = String::new();
        for p in self.parts() {
            if !t.is_empty() {
                t.push('-');
            }
            t.push_str(p.trim());
        }
        t
    }
    // calls itself may reach an override
    fn shout(&self) -> String {
        println!("shout");
        let mut t = String::new();
        for p in self.parts() {
            if !t.is_empty() {
                t.push('-');
            }
            t.push_str(p.trim());
        }
        t
    }
}
pub struct Plain;
impl Pack for Plain {
    fn parts(&self) -> Vec<String> {
        vec![]
    }
}
impl Plain {
    pub fn title(&self) -> String {
        println!("title");
        let mut t = String::new();
        for p in self.parts() {
            if !t.is_empty() {
                t.push('-');
            }
            t.push_str(p.trim());
        }
        t
    }
}
pub struct Hides;
impl Pack for Hides {
    fn parts(&self) -> Vec<String> {
        vec![]
    }
}
impl Hides {
    pub fn full(&self) -> u32 {
        7
    }
    pub fn title(&self) -> String {
        println!("title");
        let mut t = String::new();
        for p in self.parts() {
            if !t.is_empty() {
                t.push('-');
            }
            t.push_str(p.trim());
        }
        t
    }
}
pub struct Own;
impl Pack for Own {
    fn parts(&self) -> Vec<String> {
        vec![]
    }
    fn full(&self) -> String {
        "own".into()
    }
}
impl Own {
    pub fn title(&self) -> String {
        println!("title");
        let mut t = String::new();
        for p in self.parts() {
            if !t.is_empty() {
                t.push('-');
            }
            t.push_str(p.trim());
        }
        t
    }
}
// an override that is the default again
pub struct Again;
impl Pack for Again {
    fn parts(&self) -> Vec<String> {
        vec![]
    }
    fn full(&self) -> String {
        let mut t = String::new();
        for p in self.parts() {
            if !t.is_empty() {
                t.push('-');
            }
            t.push_str(p.trim());
        }
        t
    }
}
// Which type comes here, and with it which `full`, is not known.
pub fn title_of(pack: &dyn Pack) -> String {
    println!("dyn");
    let mut t = String::new();
    for p in pack.parts() {
        if !t.is_empty() {
            t.push('-');
        }
        t.push_str(p.trim());
    }
    t
}
pub fn title_gen<P: Pack>(pack: &P) -> String {
    println!("gen");
    let mut t = String::new();
    for p in pack.parts() {
        if !t.is_empty() {
            t.push('-');
        }
        t.push_str(p.trim());
    }
    t
}
// An override that does more than the default cannot call it by its own name.
pub struct Loud;
impl Pack for Loud {
    fn parts(&self) -> Vec<String> {
        vec![]
    }
    fn full(&self) -> String {
        println!("loud");
        let mut t = String::new();
        for p in self.parts() {
            if !t.is_empty() {
                t.push('-');
            }
            t.push_str(p.trim());
        }
        t
    }
}

// The defaults give the same, but what the types give does not.
pub trait Sampler {
    fn inputs(&self) -> Option<Vec<u32>> {
        None
    }
    fn needed(&self) -> Option<Vec<u32>> {
        None
    }
}

fn is_flat(sampler: &dyn Sampler, limit: u32) -> bool {
    let mut stack = vec![limit];
    while let Some(next) = stack.pop() {
        match sampler.inputs() {
            Some(inputs) => stack.extend(inputs.into_iter().filter(|input| *input < next)),
            None => return false,
        }
    }
    true
}

fn is_complete(sampler: &dyn Sampler, limit: u32) -> bool {
    let mut stack = vec![limit];
    while let Some(next) = stack.pop() {
        match sampler.needed() {
            Some(inputs) => stack.extend(inputs.into_iter().filter(|input| *input < next)),
            None => return false,
        }
    }
    true
}

// Two settings that are on today.
fn has_colors() -> bool {
    true
}

fn has_links() -> bool {
    true
}

fn paint(text: &str) -> String {
    let mut out = text.trim().to_uppercase();
    if has_colors() && out.len() > 3 {
        out.push_str(" on");
    }
    out.replace(' ', "_")
}

fn link(text: &str) -> String {
    let mut out = text.trim().to_uppercase();
    if has_links() && out.len() > 3 {
        out.push_str(" on");
    }
    out.replace(' ', "_")
}
