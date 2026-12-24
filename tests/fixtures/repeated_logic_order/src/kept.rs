// Checks that keep wrong advice away have to let these through.
use std::collections::HashMap;
use std::path::Path;
pub fn hex(value: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
// a `Cow<str>` goes in as a `&str`
pub fn fingerprint(root: &Path) -> String {
    let input = root.to_string_lossy();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pos(i32, i32);
pub enum Entity {
    Sign(u32),
    Chest,
}
pub struct Store {
    map: HashMap<Pos, Entity>,
    alias: HashMap<Pos, Pos>,
}
impl Store {
    fn stored(&self, pos: Pos) -> Pos {
        *self.alias.get(&pos).unwrap_or(&pos)
    }
    pub fn get(&self, pos: &Pos) -> Option<&Entity> {
        let pos = &self.stored(*pos);
        self.map.get(pos)
    }
    // It returns no borrow, and may still call what does.
    pub fn editor(&self, pos: &Pos) -> Option<u32> {
        let pos = &self.stored(*pos);
        match self.map.get(pos) {
            Some(Entity::Sign(editor)) => Some(*editor),
            _ => None,
        }
    }
}
#[derive(Clone, Copy)]
pub struct Vector {
    x: f64,
    y: f64,
    z: f64,
}
impl Vector {
    pub fn add_vector(self, other: Vector) -> Vector {
        Vector {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }
}
// `duplicate-body`: a method and a function
pub fn add(a: Vector, b: Vector) -> Vector {
    Vector {
        x: a.x + b.x,
        y: a.y + b.y,
        z: a.z + b.z,
    }
}
pub struct Package {
    direct: Vec<u32>,
    optional: HashMap<String, Vec<u32>>,
}
pub fn dependencies<'a>(package: &'a Package, extra: Option<&String>) -> Vec<&'a u32> {
    if let Some(extra) = extra {
        package.optional.get(extra).into_iter().flatten().collect()
    } else {
        package.direct.iter().collect()
    }
}
// `extra` is used again, and is `Copy`
pub fn total(packages: &[(Package, Option<&String>)]) -> u32 {
    let mut sum = 0;
    for &(ref package, extra) in packages {
        let found: Vec<&u32> = if let Some(extra) = extra {
            package.optional.get(extra).into_iter().flatten().collect()
        } else {
            package.direct.iter().collect()
        };
        for dependency in found {
            sum += dependency;
        }
        if extra.is_some() {
            sum += 1;
        }
    }
    sum
}
