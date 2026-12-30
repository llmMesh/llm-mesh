//! Which release counts as a new one.

use serde::Deserialize;

use super::Version;

/// The largest zip that GitHub may announce, 100 MB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const MAX_SIZE: u64 = 100 * 1024 * 1024;

/// A release that is newer than the running version, as GitHub describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// Whether updates are offered on this system.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub const IS_OFFERED: bool = cfg!(all(target_os = "windows", target_arch = "x86_64"));

/// The name of the zip that holds the Windows program of `version`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn asset_name(version: Version) -> String {
    format!("llm-mesh-v{version}-windows-x64.zip")
}

/// The release in GitHub's answer that is newer than `running`, if one counts.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn newer(json: &[u8], running: Version) -> Option<Release> {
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
    let wanted = asset_name(version);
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
        let release = newer(REAL, version(0, 0, 9)).expect("a newer release");
        assert_eq!(release.version, version(0, 1, 0));
        assert_eq!(release.size, 15_245_937);
        assert_eq!(release.sha256, DIGEST_BYTES);
    }

    #[test]
    fn the_running_or_an_older_release_is_not_offered() {
        assert_eq!(newer(REAL, version(0, 1, 0)), None);
        assert_eq!(newer(REAL, version(0, 2, 0)), None);
    }

    #[test]
    fn a_draft_or_prerelease_is_not_offered() {
        for field in ["draft", "prerelease"] {
            let mut value = real();
            value[field] = Value::Bool(true);
            assert_eq!(newer(&bytes(&value), version(0, 0, 9)), None, "{field}");
        }
    }

    #[test]
    fn no_asset_of_the_expected_name_means_no_release() {
        let mut value = real();
        value["assets"][0]["name"] = json!("llm-mesh-v0.1.0-linux-x64.zip");
        assert_eq!(newer(&bytes(&value), version(0, 0, 9)), None);
    }

    #[test]
    fn a_digest_that_is_missing_or_not_sha256_of_64_digits_means_no_release() {
        let mut missing = real();
        let _ = missing["assets"][0].as_object_mut().unwrap().remove("digest");
        assert_eq!(newer(&bytes(&missing), version(0, 0, 9)), None, "missing");

        for digest in [
            format!("sha512:{DIGEST}"),
            format!("sha256:{}", &DIGEST[..63]),
            format!("sha256:{DIGEST}0"),
        ] {
            let mut value = real();
            value["assets"][0]["digest"] = json!(digest);
            assert_eq!(newer(&bytes(&value), version(0, 0, 9)), None, "{digest}");
        }
    }

    #[test]
    fn a_size_of_zero_or_more_than_100_mb_means_no_release() {
        let mut zero = real();
        zero["assets"][0]["size"] = json!(0);
        assert_eq!(newer(&bytes(&zero), version(0, 0, 9)), None, "zero");

        let mut too_big = real();
        too_big["assets"][0]["size"] = json!(100 * 1024 * 1024 + 1);
        assert_eq!(newer(&bytes(&too_big), version(0, 0, 9)), None, "too big");

        let mut largest = real();
        largest["assets"][0]["size"] = json!(100 * 1024 * 1024);
        assert_eq!(
            newer(&bytes(&largest), version(0, 0, 9)).map(|release| release.size),
            Some(100 * 1024 * 1024)
        );
    }

    #[test]
    fn an_answer_that_is_not_a_release_means_no_release() {
        assert_eq!(newer(b"[]", version(0, 0, 9)), None);
        assert_eq!(newer(b"<html><body>Sign in</body></html>", version(0, 0, 9)), None);
        assert_eq!(newer(b"", version(0, 0, 9)), None);
    }

    #[test]
    fn the_asset_name_holds_the_version_and_the_system() {
        assert_eq!(asset_name(version(0, 3, 0)), "llm-mesh-v0.3.0-windows-x64.zip");
    }
}
