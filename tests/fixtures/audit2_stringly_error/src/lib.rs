use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

#[derive(Debug)]
pub struct ParseError;

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("parse error")
    }
}

impl std::error::Error for ParseError {}

// ---- positive (exported types with stringly FromStr / TryFrom) ----

pub struct PublicId(pub u32);

impl FromStr for PublicId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u32>().map(Self).map_err(|e| e.to_string())
    }
}

pub struct PublicCode(pub u16);

impl TryFrom<u32> for PublicCode {
    type Error = &'static str;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        u16::try_from(value).map(Self).map_err(|_| "overflow")
    }
}

pub struct PublicCow(pub u8);

impl FromStr for PublicCow {
    type Err = Cow<'static, str>;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u8>()
            .map(Self)
            .map_err(|_| Cow::Borrowed("invalid"))
    }
}

// ---- negative (private/unexported types or typed errors) ----

struct PrivateId(u32);

impl FromStr for PrivateId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u32>().map(Self).map_err(|e| e.to_string())
    }
}

mod hidden {
    use std::str::FromStr;

    pub struct Unexported(pub u32);

    impl FromStr for Unexported {
        type Err = String;

        fn from_str(s: &str) -> Result<Self, Self::Err> {
            s.parse::<u32>().map(Self).map_err(|e| e.to_string())
        }
    }
}

pub struct TypedId(pub u32);

impl FromStr for TypedId {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u32>().map(Self).map_err(|_| ParseError)
    }
}

pub struct TypedCode(pub u16);

impl TryFrom<u32> for TypedCode {
    type Error = ParseError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        u16::try_from(value).map(Self).map_err(|_| ParseError)
    }
}

pub fn use_private(s: &str) -> Option<u32> {
    let a = s.parse::<PrivateId>().ok().map(|v| v.0);
    let b = s.parse::<hidden::Unexported>().ok().map(|v| v.0);
    a.or(b)
}
