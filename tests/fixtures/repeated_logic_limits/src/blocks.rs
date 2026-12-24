//! Blocks that two functions share, and what keeps them from being a function.

/// The block is a small part of each function.
pub mod long {
    pub fn mixed(mut x: u32, y: u32) -> u32 {
        let a = x.wrapping_add(y).wrapping_mul(3);
        let b = a.wrapping_sub(y).wrapping_mul(5);
        let c = b.wrapping_add(a).wrapping_mul(7);
        let d = c.wrapping_sub(b).wrapping_mul(11);
        x = d.wrapping_add(c);
        x = (x ^ 1) + (x | 2) * 3 - (x & 4);
        x = (x + 5) ^ (x - 6) * 7 & (x | 8);
        x = (x * 9) - (x ^ 10) + 11 | (x + 12);
        x = (x | 13) & (x * 14) ^ 15 + (x - 16);
        x = (x & 17) * (x + 18) | 19 - (x ^ 20);
        x = (x - 21) | (x & 22) + 23 * (x | 24);
        x = (x << 1) + (x >> 2) ^ 25 | (x << 3);
        x = (x >> 4) - (x << 5) & 26 ^ (x >> 6);
        x
    }

    pub fn listed(mut x: u32, y: u32) -> u32 {
        let a = x.wrapping_add(y).wrapping_mul(3);
        let b = a.wrapping_sub(y).wrapping_mul(5);
        let c = b.wrapping_add(a).wrapping_mul(7);
        let d = c.wrapping_sub(b).wrapping_mul(11);
        x = d.wrapping_add(c);
        let mut list = Vec::new();
        for n in 0..x {
            match n % 9 {
                0 => list.push(n.rotate_left(1).count_ones()),
                1 => list.push(n.leading_zeros().pow(2)),
                2 => list.extend([n.trailing_zeros(), n.swap_bytes()]),
                3 => list.insert(0, n.reverse_bits().max(4)),
                4 => list.truncate(n.isqrt() as usize),
                5 => list.retain(|m| m.abs_diff(n) != 6),
                6 => list.resize(n.min(7) as usize, n.not_zero()),
                7 => list.rotate_left(n.clamp(1, 8) as usize),
                _ => list.reverse(),
            }
        }
        list.iter().fold(0, |sum, n| sum.max(*n))
    }

    trait NotZero {
        fn not_zero(self) -> u32;
    }

    impl NotZero for u32 {
        fn not_zero(self) -> u32 {
            if self == 0 { 1 } else { self }
        }
    }
}

/// The caller cannot lend `self` and a mob of it, so only the lines without `self` go in.
pub mod lent_with_owner {
    pub struct Mob {
        id: u32,
        mount: u32,
        speed: u32,
        steps: u32,
    }

    pub struct Game {
        mobs: Vec<Mob>,
        seated: u32,
    }

    impl Game {
        fn seat(&mut self, id: u32, mount: u32) {
            self.seated += id * mount;
        }

        pub fn pick_up(&mut self, id: u32, cart: u32) {
            println!("pick up {id}");
            if let Some(mob) = self.mobs.iter_mut().find(|mob| mob.id == id) {
                mob.mount = cart * 2 + 1;
                mob.speed = mob.steps / 3 + cart;
                mob.steps = mob.speed.max(9);
                self.seat(id, cart);
                self.seat(cart, id);
            }
        }

        pub fn push(&mut self, id: u32, cart: u32) -> usize {
            let Some(mob) = self.mobs.iter_mut().find(|mob| mob.id == id) else {
                return 0;
            };
            mob.mount = cart * 2 + 1;
            mob.speed = mob.steps / 3 + cart;
            mob.steps = mob.speed.max(9);
            self.seat(id, cart);
            self.seat(cart, id);
            self.mobs.len()
        }
    }
}

/// Of the parts only fields go in, but the caller cannot lend them with `self` either.
pub mod lent_by_field {
    pub struct Build {
        rows: Vec<u32>,
        bytes: usize,
    }

    pub struct Probe {
        rows: Vec<u32>,
        bytes: usize,
    }

    pub struct Join {
        builds: Vec<Build>,
        probes: Vec<Probe>,
        left: usize,
        log: Vec<u32>,
    }

    impl Join {
        pub fn spill_build(&mut self, index: usize) {
            println!("build {index}");
            let part = &mut self.builds[index];
            self.log.extend(part.rows.drain(..).filter(|row| row % 7 > 2));
            self.left -= part.bytes * 3 + 1;
            self.log.push(part.rows.len() as u32 * 5);
            part.bytes = self.log.len() / 2;
        }

        pub fn spill_probe(&mut self, index: usize) -> usize {
            let part = &mut self.probes[index];
            self.log.extend(part.rows.drain(..).filter(|row| row % 7 > 2));
            self.left -= part.bytes * 3 + 1;
            self.log.push(part.rows.len() as u32 * 5);
            part.bytes = self.log.len() / 2;
            self.left
        }
    }
}

/// The last `let` has nothing to do with the statements before it.
pub mod next_list {
    pub fn sorted(names: &mut Vec<String>, by: usize) -> usize {
        names.sort_by_key(|name| name.len() % by);
        names.retain(|name| !name.is_empty() && name.len() < by * 3);
        names.truncate(by / 2 + 1);
        let mut out = Vec::new();
        out.push(by);
        out.len()
    }

    pub fn counted(names: &mut Vec<String>, by: usize) -> usize {
        println!("{by}");
        names.sort_by_key(|name| name.len() % by);
        names.retain(|name| !name.is_empty() && name.len() < by * 3);
        names.truncate(by / 2 + 1);
        let mut out = Vec::new();
        out.extend(names.iter().map(String::len));
        out.len()
    }
}

/// What `most` shares with `least` starts earlier than what it shares with `more`.
pub mod two_partners {
    pub fn least(list: &mut Vec<u32>, by: u32) {
        println!("least {by}");
        list.dedup_by_key(|n| *n / by + 7);
        list.sort_by_key(|n| *n % by ^ 5);
        list.retain(|n| *n > 3 && *n < by * 3);
    }

    pub fn most(list: &mut Vec<u32>, by: u32) {
        println!("{by}");
        list.dedup_by_key(|n| *n / by + 7);
        list.sort_by_key(|n| *n % by ^ 5);
        list.retain(|n| *n > 3 && *n < by * 3);
        list.push(by / 2 + by % 5);
        list.insert(0, by * 3 - by % 11);
    }

    pub fn more(list: &mut Vec<u32>, by: u32) -> usize {
        list.sort_by_key(|n| *n % by ^ 5);
        list.retain(|n| *n > 3 && *n < by * 3);
        list.push(by / 2 + by % 5);
        list.insert(0, by * 3 - by % 11);
        list.len()
    }
}

/// One value cannot go in as `&mut` and as what is in it now.
pub mod read_and_written {
    pub struct Walk<'a> {
        bounds: &'a mut Option<(u32, u32)>,
        steps: u32,
    }

    pub fn grow(bounds: &mut Option<(u32, u32)>, low: u32, high: u32) {
        println!("grow");
        let (low, high) = (low.min(high) * 2, low.max(high) * 3 + 1);
        *bounds = Some(match *bounds {
            Some((from, to)) => (from.min(low), to.max(high)),
            None => (low, high),
        });
    }

    impl Walk<'_> {
        pub fn step(&mut self, low: u32, high: u32) {
            self.steps += 1;
            let (low, high) = (low.min(high) * 2, low.max(high) * 3 + 1);
            *self.bounds = Some(match *self.bounds {
                Some((from, to)) => (from.min(low), to.max(high)),
                None => (low, high),
            });
        }
    }
}
