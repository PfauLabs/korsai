// Copies whose generic parameters promise different things.
use std::fmt::Display;
use std::hash::Hash;

fn show_sized<T: Display>(value: &T, width: usize) -> String {
    let mut text = value.to_string();
    while text.len() < width * 2 + 1 {
        text.push('.');
    }
    text.to_uppercase()
}

fn show_any<T: Display + ?Sized>(value: &T, width: usize) -> String {
    let mut text = value.to_string();
    while text.len() < width * 2 + 1 {
        text.push('.');
    }
    text.to_uppercase()
}

// `Eq` promises `PartialEq`, so the second takes all that the first does.
fn count_keys<T: Hash + Eq + Clone>(items: &[T]) -> usize {
    let mut count = 0;
    for (at, item) in items.iter().enumerate() {
        if items[..at].iter().all(|other| other != item) {
            count += at * 2 + 1;
        }
    }
    count
}

fn count_values<T: PartialEq>(items: &[T]) -> usize {
    let mut count = 0;
    for (at, item) in items.iter().enumerate() {
        if items[..at].iter().all(|other| other != item) {
            count += at * 2 + 1;
        }
    }
    count
}

// Each asks for something that the other does not.
fn join_shown<T: Display + Send>(items: &[T]) -> String {
    let mut out = String::new();
    for item in items {
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&item.to_string());
    }
    out
}

fn join_named<T: Display + Clone>(items: &[T]) -> String {
    let mut out = String::new();
    for item in items {
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&item.to_string());
    }
    out
}

// rustc has to be asked about these types in the function that has them.
struct Ring<T, const N: usize> {
    items: [T; N],
}

fn first_of<const N: usize>(
    ring: Ring<Vec<u8>, N>,
    pick: impl for<'a> Fn(&'a [u8]) -> &'a [u8],
) -> usize {
    let items = ring;
    let first = items.items.first().map(|item| pick(item));
    first.map_or(N, <[u8]>::len)
}

// The code that is off here is the same too, whatever the parameter is called.
fn flush_file(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(any())]
    path.metadata()?;
    #[cfg(all())]
    std::fs::File::open(path)?.sync_all()?;
    println!("{} is on the disk", path.display());
    Ok(())
}

fn flush_folder(folder: &std::path::Path) -> std::io::Result<()> {
    // It has to be on the disk.
    #[cfg(any())]
    folder.metadata()?;
    #[cfg(all())]
    std::fs::File::open(folder)?.sync_all()?;
    println!("{} is on the disk", folder.display());
    Ok(())
}

// Here it is not.
fn flush_link(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(any())]
    path.read_link()?;
    #[cfg(all())]
    std::fs::File::open(path)?.sync_all()?;
    println!("{} is on the disk", path.display());
    Ok(())
}

// Two functions that do the same still have two names.
fn mix(x: u64) -> u64 {
    (x + 1) * 3 ^ (x >> 2)
}

fn blend(x: u64) -> u64 {
    (x + 1) * 3 ^ (x >> 2)
}

fn name_of_mix(n: usize) -> String {
    let name = std::any::type_name_of_val(&mix);
    if name.len() > n * 2 { name[n + 1..].to_owned() } else { name.repeat(n + 3) }
}

fn name_of_blend(n: usize) -> String {
    let name = std::any::type_name_of_val(&blend);
    if name.len() > n * 2 { name[n + 1..].to_owned() } else { name.repeat(n + 3) }
}
