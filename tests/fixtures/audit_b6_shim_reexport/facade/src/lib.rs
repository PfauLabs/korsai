pub use dep::PublicUse;
pub type PublicAlias = dep::PublicAlias;

mod private {
    pub use dep::PrivateUse;
    pub type PrivateAlias = dep::PrivateAlias;

    pub fn touch() -> (PrivateUse, PrivateAlias) {
        (PrivateUse::default(), PrivateAlias::default())
    }
}

pub fn run() -> usize {
    let _ = private::touch();
    1
}
