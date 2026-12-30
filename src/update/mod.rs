//! Updates from within the app: which release counts, and what is in its zip.

pub mod fetch;
pub mod package;
pub mod release;
pub mod replace;
pub mod restart;
#[cfg(test)]
pub(crate) mod test_support;
pub mod work;

use std::fmt;
use std::io;
use std::str::FromStr;
use std::sync::Arc;

pub use release::Program;
use release::Release;
use replace::Place;

/// Which fetch a piece of news is about: only the latest one counts.
pub type FetchId = u64;

/// What the update thread tells the core.
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateNews {
    Checked(Result<Option<Release>, CouldNotAsk>),
    Progress { fetch: FetchId, percent: u8 },
    Ready { fetch: FetchId },
    Failed { fetch: FetchId, why: UpdateProblem },
}

/// Why no answer came from GitHub. There is no more to tell the user.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CouldNotAsk;

/// Where the update thread sends its news. It is called while a lock is held: it must return at
/// once and must not call the control.
pub type UpdateSink = Arc<dyn Fn(UpdateNews) + Send + Sync>;

/// What the core can ask of the update thread. The first three return at once.
pub trait UpdateControl: Send + Sync {
    fn check(&self);
    fn fetch(&self, fetch: FetchId, release: Release);
    fn cancel(&self);
    fn swap(&self) -> Result<(), UpdateProblem>;
    fn drop_old(&self) -> bool;
    /// Where the new program is, for the restart after the core has ended.
    fn place(&self) -> Place;
}

/// Starts the update thread. A `.new` left from before is removed.
pub fn start(place: Place, news: UpdateSink, program: Program) -> io::Result<impl UpdateControl> {
    work::start(place, news, program)
}

/// Writes a line to standard error, ignoring errors: stderr may be absent or a pipe nobody reads.
pub(crate) fn log(message: fmt::Arguments<'_>) {
    use std::io::Write;

    let mut stderr = std::io::stderr();
    let _ = writeln!(stderr, "{message}");
}

/// Why an update did not happen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdateProblem {
    NoConnection,
    BadDownload,
    FolderNotWritable,
    DiskFull,
    SelfCheck,
    OldInTheWay,
    ReplaceRefused,
    Busy,
    DidNotStart { back_to: Version },
}

/// A version of the app: three numbers, compared number by number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl serde::Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        text.parse()
            .map_err(|()| <D::Error as serde::de::Error>::custom("a version has three numbers"))
    }
}

impl Version {
    /// The version of the program that is running.
    pub fn running() -> Self {
        env!("CARGO_PKG_VERSION")
            .parse()
            .expect("the package version has three numbers")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for Version {
    type Err = ();

    /// Takes exactly three numbers without leading zeros, as `0.3.0`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split('.');
        let major = part(parts.next().ok_or(())?)?;
        let minor = part(parts.next().ok_or(())?)?;
        let patch = part(parts.next().ok_or(())?)?;
        if parts.next().is_some() {
            return Err(());
        }
        Ok(Version { major, minor, patch })
    }
}

fn part(text: &str) -> Result<u32, ()> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    if text.len() > 1 && text.starts_with('0') {
        return Err(());
    }
    text.parse().map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_number_by_number() {
        let older: Version = "0.9.9".parse().unwrap();
        let newer: Version = "0.10.0".parse().unwrap();
        assert!(newer > older);
    }

    #[test]
    fn a_version_takes_only_three_numbers_without_a_prefix_or_suffix() {
        for text in ["v0.1.0", "0.1", "0.1.0-rc1", "0.01.0", "0.1.0 "] {
            assert!(text.parse::<Version>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_version_is_shown_as_three_numbers() {
        assert_eq!(Version { major: 0, minor: 3, patch: 0 }.to_string(), "0.3.0");
        assert_eq!(Version::running().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
