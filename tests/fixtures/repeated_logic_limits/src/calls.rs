//! A function that is there already, and code that has to become a new one.

/// `start` wants a reason, which the code has no use for.
pub mod unused {
    pub struct Fade {
        left: u32,
        shown: u32,
    }

    impl Fade {
        pub fn start(&mut self, _reason: &str) {
            self.left = self.shown * 3 + 1;
            self.shown = self.left.min(90);
        }

        pub fn stop(&mut self) {
            println!("stop {}", self.left);
            self.left = self.shown * 3 + 1;
            self.shown = self.left.min(90);
        }
    }
}

/// The arguments do something, in the order in which `tag` takes them.
pub mod in_order {
    use std::io::Read;

    pub struct Tag {
        id: usize,
        first: u8,
        second: u8,
        sum: usize,
    }

    fn byte(from: &mut impl Read) -> u8 {
        let mut byte = [0];
        from.read(&mut byte).map_or(0, |_| byte[0])
    }

    pub fn tag(id: &str, first: u8, second: u8, more: &[usize]) -> Tag {
        Tag {
            id: id.len(),
            first,
            second,
            sum: more.iter().sum::<usize>() * 3 + more.len() / 2 + 1,
        }
    }

    pub fn same_order(from: &mut impl Read, more: &[usize]) -> usize {
        let tag = Tag {
            id: "same".len(),
            first: byte(from),
            second: byte(from),
            sum: more.iter().sum::<usize>() * 3 + more.len() / 2 + 1,
        };
        tag.id + tag.sum
    }

    pub fn other_order(from: &mut impl Read, more: &[usize]) -> usize {
        let tag = Tag {
            id: "other".len(),
            second: byte(from),
            first: byte(from),
            sum: more.iter().sum::<usize>() * 3 + more.len() / 2 + 1,
        };
        tag.id + tag.sum + usize::from(tag.first / tag.second)
    }
}

/// The lifetimes differ, and the result has none of them.
pub mod lifetimes {
    use std::error::Error;

    pub fn read_in(folder: &str, names: &[&str]) -> Result<usize, Box<dyn Error>> {
        let path = [folder, &names.join("-")].concat();
        let text = std::fs::read_to_string(path)?;
        if text.is_empty() {
            return Err("nothing there".into());
        }
        Ok(text.len() * 2)
    }

    pub fn read_here(names: &[&str]) -> Result<usize, Box<dyn Error>> {
        let path = ["here/", &names.join("-")].concat();
        let text = std::fs::read_to_string(path)?;
        if text.is_empty() {
            return Err("nothing there".into());
        }
        Ok(text.len() * 2)
    }

    pub struct View<'a> {
        names: Vec<&'a str>,
    }

    impl View<'_> {
        pub fn shows_much(&self) -> bool {
            self.names.iter().any(|name| name.len() > 3) && self.names.len() > 9
        }
    }

    pub fn has_much(view: &View<'_>) -> bool {
        view.names.iter().any(|name| name.len() > 3) && view.names.len() > 9
    }
}

/// Two tests of values of two types: one closure takes the place of each.
pub mod tests_of_types {
    pub struct Value {
        text: String,
        int: Option<i32>,
    }

    pub fn with_text(values: &[Value], from: usize, text: &str) -> Option<usize> {
        let part = values.get(from..)?;
        let index = part.iter().position(|value| *value.text == *text)?;
        Some((index + from) * 2 - part.len())
    }

    pub fn with_int(values: &[Value], from: usize, int: i32) -> Option<usize> {
        let part = values.get(from..)?;
        let index = part.iter().position(|value| value.int == Some(int))?;
        Some((index + from) * 2 - part.len())
    }
}

/// One of them keeps the map behind an `Arc`.
pub mod pointers {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    pub struct Shared {
        places: Mutex<HashMap<u32, u32>>,
    }

    pub struct Place {
        by_source: Arc<Mutex<HashMap<u32, u32>>>,
        key: u32,
    }

    impl Shared {
        pub fn give_back(&self, key: u32) {
            println!("back {key}");
            let mut places = self.places.lock().unwrap();
            if let Some(count) = places.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    places.remove(&key);
                }
            }
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let key = self.key;
            let mut places = self.by_source.lock().unwrap();
            if let Some(count) = places.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    places.remove(&key);
                }
            }
        }
    }
}

/// A parameter has to live as long as what `Self` borrows, or the borrow of `self` does, which the
/// functions beside the methods cannot promise. Behind a `&` any time will do, but for a `Cell`.
pub mod tied_to_self {
    use std::cell::Cell;

    pub struct Last<'a> {
        name: Cell<&'a str>,
    }

    impl<'a> Last<'a> {
        pub fn weigh(&self, name: &'a str, by: usize) -> usize {
            let before = self.name.get();
            (before.len() + by * 23).max(name.len() / 2) - 1
        }
    }

    pub fn weighed(last: &Last<'_>, name: &str, by: usize) -> usize {
        let before = last.name.get();
        (before.len() + by * 23).max(name.len() / 2) - 1
    }

    pub struct View<'a> {
        names: Vec<&'a str>,
    }

    impl<'a> View<'a> {
        pub fn score(&mut self, name: &'a str, by: usize) -> usize {
            self.names.retain(|known| known.len() > 3);
            self.names.len() * by + name.len() * 5 + 7
        }

        pub fn rank(&mut self, name: &'a str, by: usize) -> usize {
            self.names.dedup();
            (self.names.capacity() - by).pow(2) + name.trim().len() / 11
        }

        pub fn longest<'b: 'a>(&mut self, name: &'b str) -> usize {
            self.names.reverse();
            let longest = self.names.iter().map(|known| known.len()).max();
            longest.unwrap_or(1).max(name.len()) + 13
        }

        pub fn covers(&self, other: &View<'a>, by: usize) -> bool {
            let most = self.names.iter().map(|name| name.len() + by).max();
            most > other.names.iter().map(|name| name.len() * 29).max()
        }

        pub fn shorten(&'a mut self, to: usize) -> usize {
            self.names.truncate(to);
            self.names.iter().map(|known| known.len() * 17).sum::<usize>() - to
        }
    }

    pub fn covered(view: &View<'_>, other: &View<'_>) -> bool {
        println!("{}", other.names.len());
        let most = view.names.iter().map(|name| name.len() + 31).max();
        most > other.names.iter().map(|name| name.len() * 29).max()
    }

    pub fn scored(view: &mut View<'_>, name: &str, by: usize) -> usize {
        view.names.retain(|known| known.len() > 3);
        view.names.len() * by + name.len() * 5 + 7
    }

    pub fn ranked(view: &mut View<'_>, name: &str) -> usize {
        view.names.dedup();
        (view.names.capacity() - 3).pow(2) + name.trim().len() / 11
    }

    pub fn ranked_and_shown(view: &mut View<'_>, name: &str) -> usize {
        view.names.dedup();
        let rank = (view.names.capacity() - 3).pow(2) + name.trim().len() / 11;
        println!("{rank}");
        rank * 19
    }

    pub fn longest_in(view: &mut View<'_>, name: &str) -> usize {
        view.names.reverse();
        let longest = view.names.iter().map(|known| known.len()).max();
        longest.unwrap_or(1).max(name.len()) + 13
    }

    pub fn shortened(view: &mut View<'_>, to: usize) -> usize {
        view.names.truncate(to);
        view.names.iter().map(|known| known.len() * 17).sum::<usize>() - to
    }
}

/// `v1_2` and `v1_3` are two versions, and so are `v1_10` and `v11_0`.
pub mod versions {
    pub mod v1_10 {
        pub fn read(input: &str) -> Option<u64> {
            let s = input.trim_end().strip_suffix("of 1.10")?;
            let n: u64 = s.parse().ok()?;
            Some(n.wrapping_mul(6).rotate_left(3) ^ 0x55)
        }
    }

    pub mod v11_0 {
        pub fn read(input: &str) -> Option<u64> {
            let s = input.trim_end().strip_suffix("of 11.0")?;
            let n: u64 = s.parse().ok()?;
            Some(n.wrapping_mul(6).rotate_left(3) ^ 0x55)
        }
    }

    pub mod v1_2 {
        pub fn parse(input: &str) -> Option<u64> {
            let s = input.trim().strip_prefix("1.2:")?;
            let n: u64 = s.parse().ok()?;
            Some(n.saturating_mul(5).saturating_add(9) / 7)
        }
    }

    pub mod v1_3 {
        pub fn parse(input: &str) -> Option<u64> {
            let s = input.trim().strip_prefix("1.3:")?;
            let n: u64 = s.parse().ok()?;
            Some(n.saturating_mul(5).saturating_add(9) / 7)
        }
    }
}
