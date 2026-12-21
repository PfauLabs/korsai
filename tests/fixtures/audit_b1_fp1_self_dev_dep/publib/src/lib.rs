#[cfg(feature = "extra")]
pub fn extra_api() -> u32 {
    1
}

pub mod inner {
    #[cfg(test)]
    pub fn leaked_cfg_test() -> u32 {
        2
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn uses_extra_and_cfg_test() {
        assert_eq!(crate::extra_api(), 1);
        assert_eq!(crate::inner::leaked_cfg_test(), 2);
    }
}
