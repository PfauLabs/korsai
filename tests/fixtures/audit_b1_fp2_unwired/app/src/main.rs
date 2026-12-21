trait Marker {
    fn tag() -> u32;
}

struct LiveTag;
impl Marker for LiveTag {
    fn tag() -> u32 {
        1
    }
}

struct DeadTag;
impl Marker for DeadTag {
    fn tag() -> u32 {
        2
    }
}

struct LiveBox(u32);
type LiveAlias = LiveBox;

impl LiveAlias
where
    LiveTag: Marker,
{
    fn run(&self) -> u32 {
        self.0
    }

    #[allow(dead_code)]
    fn unused_inherent(&self) -> u32 {
        self.0 + 1
    }
}

#[allow(dead_code)]
struct DeadBox(u32);
#[allow(dead_code)]
type DeadAlias = DeadBox;

impl DeadAlias
where
    DeadTag: Marker,
{
    #[allow(dead_code)]
    fn dead_method(&self) -> u32 {
        self.0
    }
}

fn main() {
    let b = LiveBox(5u32);
    println!("{}", b.run());
}
