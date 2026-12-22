//! Semantic Versioning 2.0.0 parsing, ordering, and range matching.
use anyhow::{Context, Result, bail, ensure};
use std::{cmp::Ordering, fmt};

#[derive(Clone, Debug)]
pub(crate) struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreId>,
    raw: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreId {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            // Per SemVer 2.0.0 §11.4.1, numeric identifiers always have lower precedence.
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SemVer {}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                // A normal version has higher precedence than a pre-release version.
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

fn valid_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'))
}

fn valid_identifiers(s: &str, prerelease: bool) -> bool {
    s.split('.').all(|id| {
        !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (!prerelease || !id.bytes().all(|b| b.is_ascii_digit()) || valid_number(id))
    })
}

impl SemVer {
    pub fn parse(version: &str) -> Result<Self> {
        let (base, build) = version
            .split_once('+')
            .map_or((version, None), |(v, b)| (v, Some(b)));
        let (core, pre_raw) = base
            .split_once('-')
            .map_or((base, None), |(v, p)| (v, Some(p)));
        let parts: Vec<&str> = core.split('.').collect();
        ensure!(
            version.len() <= 64
                && parts.len() == 3
                && parts.iter().copied().all(valid_number)
                && pre_raw.is_none_or(|s| valid_identifiers(s, true))
                && build.is_none_or(|s| valid_identifiers(s, false)),
            "invalid semantic version '{version}', expected MAJOR.MINOR.PATCH"
        );
        let major = parts[0]
            .parse::<u64>()
            .with_context(|| format!("invalid major version in '{version}'"))?;
        let minor = parts[1]
            .parse::<u64>()
            .with_context(|| format!("invalid minor version in '{version}'"))?;
        let patch = parts[2]
            .parse::<u64>()
            .with_context(|| format!("invalid patch version in '{version}'"))?;
        let pre = match pre_raw {
            None => Vec::new(),
            Some(s) => s
                .split('.')
                .map(|id| {
                    if id.bytes().all(|b| b.is_ascii_digit()) {
                        Ok(PreId::Numeric(id.parse::<u64>().with_context(|| {
                            format!("numeric pre-release overflow in '{version}'")
                        })?))
                    } else {
                        Ok(PreId::AlphaNumeric(id.to_owned()))
                    }
                })
                .collect::<Result<Vec<_>>>()?,
        };
        Ok(Self {
            major,
            minor,
            patch,
            pre,
            raw: version.to_owned(),
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VersionReq {
    comparators: Vec<Comparator>,
    raw: String,
}

#[derive(Clone, Debug)]
enum Comparator {
    Wildcard,
    Exact(SemVer),
    Greater(SemVer),
    GreaterEq(SemVer),
    Less(SemVer),
    LessEq(SemVer),
    Caret(SemVer),
    Tilde(SemVer),
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl VersionReq {
    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        ensure!(
            !trimmed.is_empty() && trimmed.len() <= 128,
            "invalid version requirement '{input}'"
        );
        let mut comparators = Vec::new();
        for part in trimmed.split(',') {
            let token = part.trim();
            ensure!(
                !token.is_empty(),
                "empty comparator in version requirement '{input}'"
            );
            let comp = if token == "*" {
                Comparator::Wildcard
            } else if let Some(rest) = token.strip_prefix(">=") {
                Comparator::GreaterEq(SemVer::parse(rest.trim())?)
            } else if let Some(rest) = token.strip_prefix("<=") {
                Comparator::LessEq(SemVer::parse(rest.trim())?)
            } else if let Some(rest) = token.strip_prefix('>') {
                Comparator::Greater(SemVer::parse(rest.trim())?)
            } else if let Some(rest) = token.strip_prefix('<') {
                Comparator::Less(SemVer::parse(rest.trim())?)
            } else if let Some(rest) = token.strip_prefix('^') {
                Comparator::Caret(SemVer::parse(rest.trim())?)
            } else if let Some(rest) = token.strip_prefix('~') {
                Comparator::Tilde(SemVer::parse(rest.trim())?)
            } else if let Some(rest) = token.strip_prefix('=') {
                Comparator::Exact(SemVer::parse(rest.trim())?)
            } else if token.starts_with(|c: char| c.is_ascii_digit()) {
                Comparator::Exact(SemVer::parse(token)?)
            } else {
                bail!("invalid version requirement '{input}'");
            };
            comparators.push(comp);
        }
        Ok(Self {
            comparators,
            raw: trimmed.to_owned(),
        })
    }

    pub fn matches(&self, candidate: &SemVer) -> bool {
        if !self
            .comparators
            .iter()
            .all(|comp| comp.matches_raw(candidate))
        {
            return false;
        }
        if candidate.is_prerelease() {
            return self
                .comparators
                .iter()
                .any(|comp| comp.allows_prerelease(candidate));
        }
        true
    }
}

fn release_tuple(major: u64, minor: u64, patch: u64) -> SemVer {
    SemVer {
        major,
        minor,
        patch,
        pre: Vec::new(),
        raw: String::new(),
    }
}

impl Comparator {
    fn version(&self) -> Option<&SemVer> {
        match self {
            Self::Wildcard => None,
            Self::Exact(v)
            | Self::Greater(v)
            | Self::GreaterEq(v)
            | Self::Less(v)
            | Self::LessEq(v)
            | Self::Caret(v)
            | Self::Tilde(v) => Some(v),
        }
    }

    fn allows_prerelease(&self, candidate: &SemVer) -> bool {
        self.version().is_some_and(|v| {
            v.is_prerelease()
                && v.major == candidate.major
                && v.minor == candidate.minor
                && v.patch == candidate.patch
        })
    }

    fn matches_raw(&self, candidate: &SemVer) -> bool {
        match self {
            Self::Wildcard => !candidate.is_prerelease(),
            Self::Exact(v) => candidate == v,
            Self::Greater(v) => candidate > v,
            Self::GreaterEq(v) => candidate >= v,
            Self::Less(v) => candidate < v,
            Self::LessEq(v) => candidate <= v,
            Self::Caret(v) => {
                if candidate < v {
                    return false;
                }
                let upper = if v.major > 0 {
                    let Some(next) = v.major.checked_add(1) else {
                        return true;
                    };
                    release_tuple(next, 0, 0)
                } else if v.minor > 0 {
                    let Some(next) = v.minor.checked_add(1) else {
                        return true;
                    };
                    release_tuple(0, next, 0)
                } else {
                    let Some(next) = v.patch.checked_add(1) else {
                        return true;
                    };
                    release_tuple(0, 0, next)
                };
                candidate < &upper
            }
            Self::Tilde(v) => {
                if candidate < v {
                    return false;
                }
                let Some(next) = v.minor.checked_add(1) else {
                    return true;
                };
                let upper = release_tuple(v.major, next, 0);
                candidate < &upper
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_precedence_follows_spec() -> Result<()> {
        let ordered = [
            "0.0.1",
            "0.1.0",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.2.0",
            "2.0.0",
        ];
        let parsed: Vec<SemVer> = ordered
            .iter()
            .map(|s| SemVer::parse(s))
            .collect::<Result<_>>()?;
        for pair in parsed.windows(2) {
            assert!(pair[0] < pair[1], "{} < {}", pair[0], pair[1]);
        }
        assert_eq!(
            SemVer::parse("1.2.3+build.1")?,
            SemVer::parse("1.2.3+build.2")?
        );
        Ok(())
    }

    #[test]
    fn range_matching_handles_caret_tilde_bounds_and_prereleases() -> Result<()> {
        let v = |s: &str| SemVer::parse(s).unwrap();

        let caret1 = VersionReq::parse("^1.2.3")?;
        assert!(!caret1.matches(&v("1.2.2")));
        assert!(caret1.matches(&v("1.2.3")));
        assert!(caret1.matches(&v("1.9.0")));
        assert!(!caret1.matches(&v("1.3.0-alpha.1")));
        assert!(!caret1.matches(&v("2.0.0-alpha.1")));
        assert!(!caret1.matches(&v("2.0.0")));

        let caret0 = VersionReq::parse("^0.2.3")?;
        assert!(caret0.matches(&v("0.2.3")));
        assert!(caret0.matches(&v("0.2.9")));
        assert!(!caret0.matches(&v("0.3.0")));

        let caret00 = VersionReq::parse("^0.0.3")?;
        assert!(caret00.matches(&v("0.0.3")));
        assert!(!caret00.matches(&v("0.0.4")));

        let tilde = VersionReq::parse("~1.2.3")?;
        assert!(tilde.matches(&v("1.2.3")));
        assert!(tilde.matches(&v("1.2.9")));
        assert!(!tilde.matches(&v("1.3.0")));

        let compound = VersionReq::parse(">=1.1.0, <2.0.0")?;
        assert!(!compound.matches(&v("1.0.9")));
        assert!(compound.matches(&v("1.1.0")));
        assert!(compound.matches(&v("1.2.0")));
        assert!(!compound.matches(&v("2.0.0-alpha.1")));
        assert!(!compound.matches(&v("2.0.0")));

        let exact = VersionReq::parse("=1.2.0")?;
        assert!(exact.matches(&v("1.2.0")));
        assert!(!exact.matches(&v("1.2.1")));

        let bare = VersionReq::parse("1.2.0")?;
        assert!(bare.matches(&v("1.2.0")));
        assert!(!bare.matches(&v("1.2.1")));

        let pre_exact = VersionReq::parse("1.2.0-alpha.1")?;
        assert!(pre_exact.matches(&v("1.2.0-alpha.1")));
        assert!(!pre_exact.matches(&v("1.2.0-alpha.2")));

        let star = VersionReq::parse("*")?;
        assert!(star.matches(&v("0.0.1")));
        assert!(star.matches(&v("5.4.3")));
        assert!(!star.matches(&v("1.0.0-alpha.1")));

        for invalid in ["", ">=1.0.0,", "^1.2", "~1", "==1.0.0", "1.00.0", "?1.0.0"] {
            assert!(VersionReq::parse(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }
}
