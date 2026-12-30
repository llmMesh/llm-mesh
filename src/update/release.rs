//! Which release counts as a new one.

use serde::Deserialize;

use super::Version;

/// The largest archive that GitHub may announce, 100 MB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const MAX_SIZE: u64 = 100 * 1024 * 1024;

/// A release that is newer than the running version, as GitHub describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// Which of the two programs an update is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // the server uses Program::Server from task 8 on
pub enum Program {
    Window,
    Server,
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
impl Program {
    /// Whether updates are offered for this program on this system.
    pub fn is_offered(self) -> bool {
        match self {
            Program::Window => cfg!(all(target_os = "windows", target_arch = "x86_64")),
            Program::Server => cfg!(all(
                target_arch = "x86_64",
                any(target_os = "windows", target_os = "linux")
            )),
        }
    }
}

/// The name of the archive that holds `program` of `version` for this system.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn asset_name(program: Program, version: Version) -> String {
    match program {
        Program::Window => format!("llm-mesh-v{version}-windows-x64.zip"),
        Program::Server if cfg!(target_os = "windows") => {
            format!("llm-mesh-server-v{version}-windows-x64.zip")
        }
        Program::Server => format!("llm-mesh-server-v{version}-linux-x64.tar.gz"),
    }
}

/// The release in GitHub's answer that is newer than `running`, if one counts.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn newer(json: &[u8], running: Version, program: Program) -> Option<Release> {
    #[derive(Deserialize)]
    struct Answer {
        tag_name: String,
        draft: bool,
        prerelease: bool,
        assets: Vec<Asset>,
    }

    #[derive(Deserialize)]
    struct Asset {
        name: String,
        size: u64,
        digest: Option<String>,
    }

    let answer: Answer = serde_json::from_slice(json).ok()?;
    if answer.draft || answer.prerelease {
        return None;
    }
    let version: Version = answer.tag_name.strip_prefix('v')?.parse().ok()?;
    if version <= running {
        return None;
    }
    let wanted = asset_name(program, version);
    let asset = answer.assets.into_iter().find(|asset| asset.name == wanted)?;
    if asset.size == 0 || asset.size > MAX_SIZE {
        return None;
    }
    let sha256 = parse_digest(asset.digest.as_deref()?)?;
    Some(Release { version, size: asset.size, sha256 })
}

/// Reads `sha256:` and 64 hex digits.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn parse_digest(digest: &str) -> Option<[u8; 32]> {
    let hex = digest.strip_prefix("sha256:")?;
    if hex.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (byte, pair) in bytes.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        *byte = hex_value(pair[0])? << 4 | hex_value(pair[1])?;
    }
    Some(bytes)
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const REAL: &[u8] = include_bytes!("testdata/release.json");
    const DIGEST: &str = "4253a541795a90c327c1c3470314f03f0058a0611e620350334694be51d6ea3e";
    const DIGEST_BYTES: [u8; 32] = [
        0x42, 0x53, 0xa5, 0x41, 0x79, 0x5a, 0x90, 0xc3, 0x27, 0xc1, 0xc3, 0x47, 0x03, 0x14, 0xf0,
        0x3f, 0x00, 0x58, 0xa0, 0x61, 0x1e, 0x62, 0x03, 0x50, 0x33, 0x46, 0x94, 0xbe, 0x51, 0xd6,
        0xea, 0x3e,
    ];

    fn version(major: u32, minor: u32, patch: u32) -> Version {
        Version { major, minor, patch }
    }

    fn real() -> Value {
        serde_json::from_slice(REAL).unwrap()
    }

    fn bytes(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    #[test]
    fn a_newer_release_is_read_with_its_size_and_digest() {
        for program in [Program::Window, Program::Server] {
            let release = newer(&with_asset(program), version(0, 0, 9), program)
                .expect("a newer release");
            assert_eq!(release.version, version(0, 1, 0), "{program:?}");
            assert_eq!(release.size, 15_245_937, "{program:?}");
            assert_eq!(release.sha256, DIGEST_BYTES, "{program:?}");
        }
    }

    #[test]
    fn the_running_or_an_older_release_is_not_offered() {
        let json = with_asset(Program::Window);
        assert_eq!(newer(&json, version(0, 1, 0), Program::Window), None);
        assert_eq!(newer(&json, version(0, 2, 0), Program::Window), None);
    }

    #[test]
    fn a_draft_or_prerelease_is_not_offered() {
        for field in ["draft", "prerelease"] {
            let mut value = real();
            value[field] = Value::Bool(true);
            assert_eq!(
                newer(&bytes(&value), version(0, 0, 9), Program::Window),
                None,
                "{field}"
            );
        }
    }

    #[test]
    fn no_asset_of_the_expected_name_means_no_release() {
        for program in [Program::Window, Program::Server] {
            let mut value = real();
            value["assets"][0]["name"] = json!(format!(
                "llm-mesh-v0.1.0-{}-x64.zip",
                if program == Program::Window { "linux" } else { "other" }
            ));
            assert_eq!(newer(&bytes(&value), version(0, 0, 9), program), None, "{program:?}");
        }
    }

    #[test]
    fn a_digest_that_is_missing_or_not_sha256_of_64_digits_means_no_release() {
        let mut missing = real();
        let _ = missing["assets"][0].as_object_mut().unwrap().remove("digest");
        assert_eq!(
            newer(&bytes(&missing), version(0, 0, 9), Program::Window),
            None,
            "missing"
        );

        for digest in [
            format!("sha512:{DIGEST}"),
            format!("sha256:{}", &DIGEST[..63]),
            format!("sha256:{DIGEST}0"),
        ] {
            let mut value = real();
            value["assets"][0]["digest"] = json!(digest);
            assert_eq!(
                newer(&bytes(&value), version(0, 0, 9), Program::Window),
                None,
                "{digest}"
            );
        }
    }

    #[test]
    fn a_size_of_zero_or_more_than_100_mb_means_no_release() {
        let mut zero = real();
        zero["assets"][0]["size"] = json!(0);
        assert_eq!(newer(&bytes(&zero), version(0, 0, 9), Program::Window), None, "zero");

        let mut too_big = real();
        too_big["assets"][0]["size"] = json!(100 * 1024 * 1024 + 1);
        assert_eq!(
            newer(&bytes(&too_big), version(0, 0, 9), Program::Window),
            None,
            "too big"
        );

        let mut largest = real();
        largest["assets"][0]["size"] = json!(100 * 1024 * 1024);
        assert_eq!(
            newer(&bytes(&largest), version(0, 0, 9), Program::Window).map(|release| release.size),
            Some(100 * 1024 * 1024)
        );
    }

    #[test]
    fn an_answer_that_is_not_a_release_means_no_release() {
        assert_eq!(newer(b"[]", version(0, 0, 9), Program::Window), None);
        assert_eq!(
            newer(b"<html><body>Sign in</body></html>", version(0, 0, 9), Program::Window),
            None
        );
        assert_eq!(newer(b"", version(0, 0, 9), Program::Window), None);
    }

    #[test]
    fn the_asset_name_holds_the_version_and_the_system() {
        assert_eq!(
            asset_name(Program::Window, version(0, 3, 0)),
            "llm-mesh-v0.3.0-windows-x64.zip"
        );
        #[cfg(target_os = "windows")]
        assert_eq!(
            asset_name(Program::Server, version(0, 3, 0)),
            "llm-mesh-server-v0.3.0-windows-x64.zip"
        );
        #[cfg(not(target_os = "windows"))]
        assert_eq!(
            asset_name(Program::Server, version(0, 3, 0)),
            "llm-mesh-server-v0.3.0-linux-x64.tar.gz"
        );
    }

    #[test]
    fn updates_are_offered_where_the_programs_run() {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            assert!(Program::Window.is_offered());
            assert!(Program::Server.is_offered());
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            assert!(!Program::Window.is_offered());
            assert!(Program::Server.is_offered());
        }
    }

    /// The real answer with an asset named for `program`.
    fn with_asset(program: Program) -> Vec<u8> {
        let mut value = real();
        value["assets"][0]["name"] = json!(asset_name(program, version(0, 1, 0)));
        bytes(&value)
    }
}
