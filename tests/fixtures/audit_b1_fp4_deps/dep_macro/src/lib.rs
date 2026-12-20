macro_rules! make_flags {
    ($name:ident) => {
        pub struct $name(pub u32);
        const _: () = {
            impl $name {
                pub const ENABLED: u32 = 1;
            }
        };
    };
}

make_flags!(EnvFlags);

pub fn init(mask: u32) -> u32 {
    mask | 2
}

pub fn other_export() -> u32 {
    3
}
