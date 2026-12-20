pub mod sub {
    pub struct Entry {
        pub same_pub: u32,
        pub wider_pub: u32,
        pub(crate) wider_crate: u32,
        pub(crate) same_crate: u32,
    }

    impl Entry {
        pub fn new() -> Self {
            Self {
                same_pub: 1,
                wider_pub: 2,
                wider_crate: 3,
                same_crate: 4,
            }
        }

        pub fn same_pub(&self) -> u32 {
            self.same_pub
        }

        pub(crate) fn wider_pub(&self) -> u32 {
            self.wider_pub
        }

        fn wider_crate(&self) -> u32 {
            self.wider_crate
        }

        pub(crate) fn same_crate(&self) -> u32 {
            self.same_crate
        }

        pub fn total(&self) -> u32 {
            self.same_pub() + self.wider_pub() + self.wider_crate() + self.same_crate()
        }
    }
}

pub fn run() -> u32 {
    sub::Entry::new().total()
}

#[cfg(test)]
mod tests {
    #[test]
    fn uses_dev_dep() {
        let f = test_support::Fixture { value: 7 };
        assert_eq!(f.value(), 7);
    }
}
