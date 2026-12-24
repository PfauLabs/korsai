// a build script can call neither its own library nor what that depends on
fn split_env(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in input.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn split_output(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in input.split('\n') {
        let trimmed = part.trim_end();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn main() {
    let all = split_env("a,b").len() + split_output("a\nb").len();
    println!("cargo::warning={all}");
}
