//! Zero-dependency Cargo-compatible semver parser and version-requirement matcher.
//!
//! Supports `*`, `^`, `~`, `=`, `<`, `<=`, `>`, `>=`, bare versions (treated as `^`),
//! wildcards (`1.*`, `1.2.*`), comma-separated AND comparators, and semver 2.0.0
//! pre-release ordering and opt-in matching rules.

use std::cmp::Ordering;

use serde::{Deserialize, Deserializer, de};

use crate::diagnostic::Error;

/// A parsed semver 2.0.0 version (`MAJOR.MINOR.PATCH[-PRE][+BUILD]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreIdent>,
}

/// A dot-separated identifier inside a semver pre-release tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreIdent {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_pre(a: &[PreIdent], b: &[PreIdent]) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.cmp(b),
    }
}

fn strip_build<'a>(input: &'a str, full: &str) -> Result<&'a str, Error> {
    let Some((before, build)) = input.split_once('+') else {
        return Ok(input);
    };
    if build.is_empty()
        || build.split('.').any(|part| {
            part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(Error::config(format!("invalid build metadata in `{full}`")));
    }
    Ok(before)
}

impl Version {
    /// Parses a full semver 2.0.0 version string such as `1.2.3`, `0.12.1-alpha.1+build`.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error if the string is not a valid semver version.
    pub fn parse(input: &str) -> Result<Self, Error> {
        let trimmed = input.trim();
        let without_build = strip_build(trimmed, input)?;
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre_str)) => (core, parse_pre(pre_str, input)?),
            None => (without_build, Vec::new()),
        };
        let mut parts = core.split('.');
        let (Some(maj), Some(min), Some(pat), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(Error::config(format!("invalid version `{input}`")));
        };
        Ok(Self {
            major: parse_num(maj, input)?,
            minor: parse_num(min, input)?,
            patch: parse_num(pat, input)?,
            pre,
        })
    }

    /// Whether this version carries a pre-release tag.
    #[must_use]
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

/// A Cargo-style semver requirement (comma-separated AND list of comparators).
///
/// The default requirement has no comparators and matches any version (`*`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionReq {
    comparators: Vec<Comparator>,
}

impl<'de> Deserialize<'de> for VersionReq {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Exact,
    Greater,
    GreaterEq,
    Less,
    LessEq,
    Tilde,
    Caret,
    Wildcard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Comparator {
    op: Op,
    major: u64,
    minor: Option<u64>,
    patch: Option<u64>,
    pre: Vec<PreIdent>,
}

impl VersionReq {
    /// Parses a version requirement such as `"*"`, `">=0.11, <0.13"`, `"^1.0"`, `"~0.12.0"`.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error if any comparator is empty or malformed.
    pub fn parse(input: &str) -> Result<Self, Error> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(Error::config("empty version requirement"));
        }
        if matches!(trimmed, "*" | "x" | "X") {
            return Ok(Self {
                comparators: Vec::new(),
            });
        }
        let mut comparators = Vec::new();
        for raw in trimmed.split(',') {
            let part = raw.trim();
            if part.is_empty() {
                return Err(Error::config(format!(
                    "empty comparator in version requirement `{input}`"
                )));
            }
            if matches!(part, "*" | "x" | "X") {
                continue;
            }
            comparators.push(Comparator::parse(part, input)?);
        }
        Ok(Self { comparators })
    }

    /// Returns whether `version` satisfies every comparator in this requirement.
    ///
    /// Follows Cargo's `semver` pre-release rule: an empty requirement (`*`) matches any
    /// version; otherwise a pre-release version matches only when at least one comparator
    /// specifies a pre-release on the exact same `(major, minor, patch)` triple and all
    /// comparators hold.
    #[must_use]
    pub fn matches(&self, version: &Version) -> bool {
        if self.comparators.is_empty() {
            return true;
        }
        if !self.comparators.iter().all(|cmp| cmp.matches(version)) {
            return false;
        }
        if !version.is_prerelease() {
            return true;
        }
        self.comparators.iter().any(|cmp| {
            !cmp.pre.is_empty()
                && cmp.major == version.major
                && cmp.minor == Some(version.minor)
                && cmp.patch == Some(version.patch)
        })
    }
}

impl Comparator {
    fn parse(part: &str, full: &str) -> Result<Self, Error> {
        let (explicit_op, rest) = if let Some(rest) = part.strip_prefix(">=") {
            (Some(Op::GreaterEq), rest)
        } else if let Some(rest) = part.strip_prefix("<=") {
            (Some(Op::LessEq), rest)
        } else if let Some(rest) = part.strip_prefix('>') {
            (Some(Op::Greater), rest)
        } else if let Some(rest) = part.strip_prefix('<') {
            (Some(Op::Less), rest)
        } else if let Some(rest) = part.strip_prefix('=') {
            (Some(Op::Exact), rest)
        } else if let Some(rest) = part.strip_prefix('^') {
            (Some(Op::Caret), rest)
        } else if let Some(rest) = part.strip_prefix('~') {
            (Some(Op::Tilde), rest)
        } else {
            (None, part)
        };
        let rest = rest.trim();
        let without_build = strip_build(rest, full)?;
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre_str)) => (core, parse_pre(pre_str, full)?),
            None => (without_build, Vec::new()),
        };
        let mut parts = core.split('.');
        let is_star = |s: &str| matches!(s, "*" | "x" | "X");
        let (major, minor, patch, wildcard) =
            match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some(maj), None, None, None) => (parse_num(maj, full)?, None, None, false),
                (Some(maj), Some(min), None, None) if is_star(min) => {
                    (parse_num(maj, full)?, None, None, true)
                }
                (Some(maj), Some(min), None, None) => (
                    parse_num(maj, full)?,
                    Some(parse_num(min, full)?),
                    None,
                    false,
                ),
                (Some(maj), Some(min), Some(patch_str), None) if is_star(min) => {
                    if !is_star(patch_str) {
                        return Err(Error::config(format!(
                            "invalid wildcard `{part}` in `{full}`"
                        )));
                    }
                    (parse_num(maj, full)?, None, None, true)
                }
                (Some(maj), Some(min), Some(patch_str), None) if is_star(patch_str) => (
                    parse_num(maj, full)?,
                    Some(parse_num(min, full)?),
                    None,
                    true,
                ),
                (Some(maj), Some(min), Some(patch_str), None) => (
                    parse_num(maj, full)?,
                    Some(parse_num(min, full)?),
                    Some(parse_num(patch_str, full)?),
                    false,
                ),
                _ => {
                    return Err(Error::config(format!(
                        "invalid comparator `{part}` in `{full}`"
                    )));
                }
            };
        if !pre.is_empty() && patch.is_none() {
            return Err(Error::config(format!(
                "pre-release tag requires major.minor.patch in `{part}`"
            )));
        }
        let op = match (explicit_op, wildcard) {
            (Some(_), true) => {
                return Err(Error::config(format!(
                    "wildcard cannot be combined with operator in `{part}`"
                )));
            }
            (None, true) => Op::Wildcard,
            (Some(op), false) => op,
            (None, false) => Op::Caret,
        };
        Ok(Self {
            op,
            major,
            minor,
            patch,
            pre,
        })
    }

    fn matches(&self, v: &Version) -> bool {
        match self.op {
            Op::Exact | Op::Wildcard => self.matches_exact(v),
            Op::Greater => self.cmp_specified(v) == Ordering::Greater,
            Op::GreaterEq => self.matches_exact(v) || self.cmp_specified(v) == Ordering::Greater,
            Op::Less => self.cmp_specified(v) == Ordering::Less,
            Op::LessEq => self.matches_exact(v) || self.cmp_specified(v) == Ordering::Less,
            Op::Tilde => self.matches_tilde(v),
            Op::Caret => self.matches_caret(v),
        }
    }

    fn matches_exact(&self, v: &Version) -> bool {
        if v.major != self.major {
            return false;
        }
        if let Some(minor) = self.minor
            && v.minor != minor
        {
            return false;
        }
        if let Some(patch) = self.patch {
            return v.patch == patch && v.pre == self.pre;
        }
        true
    }

    /// Compares `v` against the version components specified on this comparator, returning
    /// `Ordering::Equal` when `v` matches all specified components (including when `minor` or
    /// `patch` is omitted).
    fn cmp_specified(&self, v: &Version) -> Ordering {
        if v.major != self.major {
            return v.major.cmp(&self.major);
        }
        let Some(minor) = self.minor else {
            return Ordering::Equal;
        };
        if v.minor != minor {
            return v.minor.cmp(&minor);
        }
        let Some(patch) = self.patch else {
            return Ordering::Equal;
        };
        if v.patch != patch {
            return v.patch.cmp(&patch);
        }
        compare_pre(&v.pre, &self.pre)
    }

    fn matches_tilde(&self, v: &Version) -> bool {
        if v.major != self.major {
            return false;
        }
        if let Some(minor) = self.minor {
            if v.minor != minor {
                return false;
            }
            if let Some(patch) = self.patch {
                if v.patch != patch {
                    return v.patch > patch;
                }
                return compare_pre(&v.pre, &self.pre) != Ordering::Less;
            }
        }
        true
    }

    fn matches_caret(&self, v: &Version) -> bool {
        if v.major != self.major {
            return false;
        }
        let Some(minor) = self.minor else {
            return true;
        };
        let Some(patch) = self.patch else {
            return if self.major > 0 {
                v.minor >= minor
            } else {
                v.minor == minor
            };
        };
        if self.major > 0 {
            if v.minor != minor {
                return v.minor > minor;
            }
            if v.patch != patch {
                return v.patch > patch;
            }
        } else if minor > 0 {
            if v.minor != minor {
                return false;
            }
            if v.patch != patch {
                return v.patch > patch;
            }
        } else if v.minor != 0 || v.patch != patch {
            return false;
        }
        compare_pre(&v.pre, &self.pre) != Ordering::Less
    }
}

fn parse_num(raw: &str, full: &str) -> Result<u64, Error> {
    if raw.is_empty()
        || (raw.len() > 1 && raw.starts_with('0'))
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Error::config(format!(
            "invalid numeric component `{raw}` in `{full}`"
        )));
    }
    raw.parse::<u64>()
        .map_err(|_| Error::config(format!("numeric overflow in `{raw}` of `{full}`")))
}

fn parse_pre(raw: &str, full: &str) -> Result<Vec<PreIdent>, Error> {
    if raw.is_empty() {
        return Err(Error::config(format!("empty pre-release tag in `{full}`")));
    }
    let mut idents = Vec::new();
    for part in raw.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(Error::config(format!(
                "invalid pre-release identifier `{part}` in `{full}`"
            )));
        }
        if part.bytes().all(|b| b.is_ascii_digit()) {
            if part.len() > 1 && part.starts_with('0') {
                return Err(Error::config(format!(
                    "leading zero in numeric pre-release identifier `{part}` in `{full}`"
                )));
            }
            let n = part.parse::<u64>().map_err(|_| {
                Error::config(format!(
                    "pre-release numeric overflow in `{part}` of `{full}`"
                ))
            })?;
            idents.push(PreIdent::Numeric(n));
        } else {
            idents.push(PreIdent::AlphaNumeric(part.to_owned()));
        }
    }
    Ok(idents)
}

#[cfg(test)]
mod tests {
    use super::{Version, VersionReq};

    fn matches(req: &str, version: &str) -> bool {
        let req = VersionReq::parse(req).unwrap();
        let version = Version::parse(version).unwrap();
        req.matches(&version)
    }

    #[test]
    fn wildcard_and_ranges() {
        assert!(matches("*", "0.1.0"));
        assert!(matches("*", "1.2.3-alpha.1"));
        assert!(matches(">=0.11, <0.13", "0.11.0"));
        assert!(matches(">=0.11, <0.13", "0.12.1"));
        assert!(!matches(">=0.11, <0.13", "0.10.9"));
        assert!(!matches(">=0.11, <0.13", "0.13.0"));
        assert!(!matches(">=0.11, <0.13", "0.13.0-rc.1"));
        assert!(matches("1.*", "1.99.0"));
        assert!(!matches("1.*", "2.0.0"));
        assert!(matches("1.2.*", "1.2.9"));
        assert!(!matches("1.2.*", "1.3.0"));
    }

    #[test]
    fn caret_tilde_and_exact() {
        assert!(matches("^1.2.3", "1.2.3"));
        assert!(matches("^1.2.3", "1.9.0"));
        assert!(!matches("^1.2.3", "2.0.0"));
        assert!(matches("1.2.3", "1.5.0"));
        assert!(matches("^0.2.3", "0.2.9"));
        assert!(!matches("^0.2.3", "0.3.0"));
        assert!(matches("^0.0.3", "0.0.3"));
        assert!(!matches("^0.0.3", "0.0.4"));
        assert!(matches("^0.0", "0.0.9"));
        assert!(!matches("^0.0", "0.1.0"));

        assert!(matches("~1.2.3", "1.2.9"));
        assert!(!matches("~1.2.3", "1.3.0"));
        assert!(matches("~1.2", "1.2.5"));
        assert!(!matches("~1.2", "1.3.0"));
        assert!(matches("~1", "1.9.0"));
        assert!(!matches("~1", "2.0.0"));

        assert!(matches("=1.2.3", "1.2.3"));
        assert!(!matches("=1.2.3", "1.2.4"));
        assert!(matches("=1.2", "1.2.7"));
        assert!(!matches("=1.2", "1.3.0"));
    }

    #[test]
    fn inequalities_and_prereleases() {
        assert!(matches(">0.11, <=0.12", "0.12.5"));
        assert!(!matches(">0.11, <=0.12", "0.11.9"));
        assert!(!matches(">0.11, <=0.12", "0.13.0"));

        assert!(matches(">=0.12.0-alpha.1, <0.13", "0.12.0-alpha.2"));
        assert!(matches(">=0.12.0-alpha.1, <0.13", "0.12.0-beta.1"));
        assert!(!matches(">=0.12.0-alpha.1, <0.13", "0.12.0-alpha.0"));
        assert!(matches(">=0.12.0-alpha.1, <0.13", "0.12.0"));
        assert!(!matches(">=0.12.0-alpha.1, <0.13", "0.12.1-alpha.1"));

        // Partial upper/exact/wildcard comparators must allow pre-releases when another
        // comparator opts into pre-releases on that (major, minor, patch), and reject otherwise.
        assert!(matches(">=1.2.0-alpha.1, <=1.2", "1.2.0-alpha.2"));
        assert!(matches(">=1.2.0-alpha.1, =1.2", "1.2.0-alpha.2"));
        assert!(matches(">=1.2.0-alpha.1, 1.2.*", "1.2.0-alpha.2"));
        assert!(!matches("<=1.2", "1.2.0-alpha.2"));
        assert!(!matches("=1.2", "1.2.0-alpha.2"));
        assert!(!matches("1.2.*", "1.2.0-alpha.2"));

        // Build metadata is ignored in comparisons and validated in comparators.
        assert!(matches("=1.0.0", "1.0.0+20130313144700"));
        assert!(matches(">=1.2.3+build.1", "1.2.3"));
    }

    #[test]
    fn rejects_malformed_inputs() {
        Version::parse("1.2").unwrap_err();
        Version::parse("01.2.3").unwrap_err();
        Version::parse("1.2.3-").unwrap_err();
        VersionReq::parse("").unwrap_err();
        VersionReq::parse(">=1.2, ").unwrap_err();
        VersionReq::parse(">=1.*").unwrap_err();
        VersionReq::parse(">=1.2-alpha").unwrap_err();
        VersionReq::parse(">=1.2.3+").unwrap_err();
        VersionReq::parse(">=1.2.3+$$$").unwrap_err();
    }
}
