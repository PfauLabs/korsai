use proc_macro::TokenStream;

#[proc_macro]
pub fn same(input: TokenStream) -> TokenStream {
    let _ = norm("a_b");
    input
}

fn norm(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}
