//! Code that is written more than once.

use std::collections::HashMap;

pub fn run() {
    println!("{:?}", [above(&[1.0], 0.0), below(&[1.0], 0.0)]);
    println!("{:?}", [minutes("3m"), hours("3h"), days("3d")]);
    println!("{}", area(&["a"], "b", 3) + area_moved(&["a"], "b", 3));
    let post = Post {
        title: "A title".to_owned(),
        body: "some words".to_owned(),
    };
    println!("{}", publish(&post, &mut Vec::new()));
    println!("{:?}", post.first_long(3));
    println!("{:?}", post.shout(3));
    let env = HashMap::new();
    println!("{:?}", greeting(&env, "x"));
    println!("{:?}", initials(&env, 3));
    println!("{:?}", tail(&env, "a"));
    println!("{}", copied::plain(&["a".to_owned()], 3));
    println!("{}", copied::disguised(&["a".to_owned()], 3));
    println!("{}", weighted(&[1.0], 2.0) + util::weighted(&[1.0], 2.0));
    println!("{}", util::slug("a"));
}

// One operator differs.
fn above(values: &[f64], limit: f64) -> Vec<usize> {
    let mut found = Vec::with_capacity(values.len() / 2);
    for (index, value) in values.iter().enumerate() {
        if value.abs() > limit {
            found.push(index);
        }
    }
    if found.is_empty() {
        found.push(values.len());
    }
    found
}

fn below(values: &[f64], limit: f64) -> Vec<usize> {
    let mut found = Vec::with_capacity(values.len() / 2);
    for (index, value) in values.iter().enumerate() {
        if value.abs() < limit {
            found.push(index);
        }
    }
    if found.is_empty() {
        found.push(values.len());
    }
    found
}

// A family of three: a character and a number differ.
fn minutes(text: &str) -> Option<u64> {
    let digits = text.trim().strip_suffix('m')?;
    if digits.is_empty() || digits.len() > 9 {
        return None;
    }
    let count = digits.parse::<u64>().ok()?;
    count.checked_mul(60).filter(|&all| all < 1_000_000)
}

fn hours(text: &str) -> Option<u64> {
    let digits = text.trim().strip_suffix('h')?;
    if digits.is_empty() || digits.len() > 9 {
        return None;
    }
    let count = digits.parse::<u64>().ok()?;
    count.checked_mul(3600).filter(|&all| all < 1_000_000)
}

fn days(text: &str) -> Option<u64> {
    let digits = text.trim().strip_suffix('d')?;
    if digits.is_empty() || digits.len() > 9 {
        return None;
    }
    let count = digits.parse::<u64>().ok()?;
    count.checked_mul(86_400).filter(|&all| all < 1_000_000)
}

// Two `let`s changed places.
fn area(names: &[&str], suffix: &str, scale: usize) -> usize {
    let width = names.len() * 2;
    let height = suffix.trim().len() + 1;
    let mut out = 0;
    for index in 0..scale {
        if index % 2 == 0 {
            out += width * height;
        } else {
            out ^= index;
        }
    }
    out
}

fn area_moved(names: &[&str], suffix: &str, scale: usize) -> usize {
    let height = suffix.trim().len() + 1;
    let width = names.len() * 2;
    let mut out = 0;
    for index in 0..scale {
        if index % 2 == 0 {
            out += width * height;
        } else {
            out ^= index;
        }
    }
    out
}

struct Post {
    title: String,
    body: String,
}

// The body of `util::slug`, with the title for its parameter.
fn publish(post: &Post, all: &mut Vec<(String, usize)>) -> usize {
    let words = post.body.split_whitespace().count();
    let mut name = String::new();
    for c in post.title.chars() {
        if c.is_alphanumeric() {
            name.extend(c.to_lowercase());
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let link = name.trim_matches('-').to_string();
    all.push((link, words));
    all.len()
}

impl Post {
    fn first_long(&self, limit: usize) -> Option<&str> {
        self.body
            .split_whitespace()
            .find(|word| word.len() > limit && !word.starts_with('-'))
    }

    // The body of `first_long`.
    fn shout(&self, least: usize) -> String {
        let word = self
            .body
            .split_whitespace()
            .find(|word| word.len() > least && !word.starts_with('-'));
        word.unwrap_or("nothing").to_uppercase()
    }
}

// The same statements, with an early return, in functions that do different things.
fn greeting(env: &HashMap<String, String>, who: &str) -> Option<String> {
    let home = env.get("HOME")?;
    let Some(name) = home.rsplit('/').next().filter(|name| !name.is_empty()) else {
        return None;
    };
    let short = name.chars().take(8).collect::<String>().to_lowercase();
    Some(format!("{who}@{short}"))
}

fn initials(env: &HashMap<String, String>, times: usize) -> Option<usize> {
    if times == 0 {
        return None;
    }
    let home = env.get("HOME")?;
    let Some(name) = home.rsplit('/').next().filter(|name| !name.is_empty()) else {
        return None;
    };
    let short = name.chars().take(8).collect::<String>().to_lowercase();
    Some(short.len() * times)
}

// A third place, where a number differs.
fn tail(env: &HashMap<String, String>, end: &str) -> Option<bool> {
    let home = env.get("HOME")?;
    let Some(name) = home.rsplit('/').next().filter(|name| !name.is_empty()) else {
        return None;
    };
    let short = name.chars().take(3).collect::<String>().to_lowercase();
    Some(short.ends_with(end))
}

// `duplicate-body` reports these, and `repeated-logic` does not say it again.
mod copied {
    fn unit(x: usize) -> usize {
        if x.is_multiple_of(3) {
            x / 3 + 1
        } else {
            x * 7
        }
    }

    fn single(y: usize) -> usize {
        if y.is_multiple_of(3) {
            y / 3 + 1
        } else {
            y * 7
        }
    }

    pub fn plain(words: &[String], limit: usize) -> usize {
        let mut best = 0;
        for word in words {
            let size = word.len();
            if size > limit {
                continue;
            }
            if let Ok(number) = word.parse::<usize>() {
                best = unit(number).max(best);
            }
        }
        best
    }

    pub fn disguised(items: &[String], most: usize) -> usize {
        let mut found = 0;
        for item in items {
            let length = item.len();
            if length > most {
                continue;
            }
            match item.parse::<usize>() {
                Ok(parsed) => found = single(parsed).max(found),
                _ => {}
            }
        }
        found
    }
}

fn weighted(values: &[f64], base: f64) -> f64 {
    let mut total = base;
    for (index, value) in values.iter().enumerate() {
        if *value > 0.25 {
            total += value * 3.5;
        } else {
            total -= index as f64;
        }
    }
    total / base
}

pub fn walked(at: [i64; 3], to: [i64; 3], mut left: u32) -> Vec<i64> {
    let step = [at[0] + to[0], at[1] + to[1], at[2] + to[2]];
    let mut seen = Vec::with_capacity(21);
    while left > 0 {
        left -= 1;
        let next = left.count_ones().leading_zeros().rotate_left(left);
        if seen.len() > 22 {
            seen.drain(..seen.len() / 2 - 1);
        } else if next.is_power_of_two() {
            seen.push(i64::from(next.trailing_zeros()) << 1);
        } else {
            seen.extend(step.iter().skip(1).step_by(2));
        }
        seen.swap(0, left as usize % 23);
        seen.dedup_by(|a, b| a.abs_diff(*b) < 24);
        seen.insert(seen.len() >> 1, i64::from(next).isqrt());
        if seen.first() == seen.last() || seen.is_sorted() {
            seen.reverse();
        }
        seen.split_off(seen.len().saturating_sub(25)).clear();
    }
    seen
}
