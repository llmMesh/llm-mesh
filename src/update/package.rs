//! The zip that holds a release: its program and, if there, its licenses.

use std::io::{Cursor, Read};

use sha2::{Digest, Sha256};
use zip::ZipArchive;
use zip::result::ZipError;

use super::release::Release;

/// The largest program that is unpacked from a zip, 200 MB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const MAX_PROGRAM: u64 = 200 * 1024 * 1024;

/// What is taken out of a release's zip.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct Package {
    pub program: Vec<u8>,
    pub licenses: Option<Vec<u8>>,
}

/// The zip is not the one that the release describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct BadPackage;

/// Checks the zip against the release, then takes its program and licenses.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn open(zip: &[u8], release: &Release) -> Result<Package, BadPackage> {
    if zip.len() as u64 != release.size {
        return Err(BadPackage);
    }
    let sha256: [u8; 32] = Sha256::digest(zip).into();
    if sha256 != release.sha256 {
        return Err(BadPackage);
    }
    unpack(zip, MAX_PROGRAM)
}

/// Unpacks the program and, if there, the licenses, counting both while reading.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn unpack(zip: &[u8], limit: u64) -> Result<Package, BadPackage> {
    let mut archive = ZipArchive::new(Cursor::new(zip)).map_err(|_| BadPackage)?;
    let program = {
        let file = archive.by_name("llm_mesh.exe").map_err(|_| BadPackage)?;
        read_limited(file, limit)?
    };
    let licenses = match archive.by_name("licenses.txt") {
        Ok(file) => Some(read_limited(file, limit)?),
        Err(ZipError::FileNotFound) => None,
        Err(_) => return Err(BadPackage),
    };
    Ok(Package { program, licenses })
}

/// Reads an entry in full, refusing more than `limit` bytes.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn read_limited(mut reader: impl Read, limit: u64) -> Result<Vec<u8>, BadPackage> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buf).map_err(|_| BadPackage)?;
        if read == 0 {
            return Ok(bytes);
        }
        if bytes.len() as u64 + read as u64 > limit {
            return Err(BadPackage);
        }
        bytes.extend_from_slice(&buf[..read]);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use sha2::{Digest, Sha256};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::update::Version;
    use crate::update::release::Release;

    const PROGRAM: &[u8] = b"MZ the program that the release holds";
    const LICENSES: &[u8] = b"MIT License\n";

    fn zip_of(files: &[(&str, &[u8])], method: CompressionMethod) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(method);
        for (name, data) in files {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn release_for(zip: &[u8]) -> Release {
        Release {
            version: Version { major: 0, minor: 1, patch: 0 },
            size: zip.len() as u64,
            sha256: Sha256::digest(zip).into(),
        }
    }

    fn good_zip() -> Vec<u8> {
        zip_of(
            &[("llm_mesh.exe", PROGRAM), ("licenses.txt", LICENSES)],
            CompressionMethod::Deflated,
        )
    }

    #[test]
    fn a_good_zip_gives_the_program_and_the_licenses() {
        let zip = good_zip();
        let package = open(&zip, &release_for(&zip)).unwrap();
        assert_eq!(package.program.as_slice(), PROGRAM);
        assert_eq!(package.licenses.as_deref(), Some(LICENSES));
    }

    #[test]
    fn a_zip_without_licenses_gives_none_for_them() {
        let zip = zip_of(&[("llm_mesh.exe", PROGRAM)], CompressionMethod::Deflated);
        let package = open(&zip, &release_for(&zip)).unwrap();
        assert_eq!(package.program.as_slice(), PROGRAM);
        assert_eq!(package.licenses, None);
    }

    #[test]
    fn one_changed_byte_is_refused() {
        let zip = zip_of(&[("llm_mesh.exe", PROGRAM)], CompressionMethod::Stored);
        let name_len = u16::from_le_bytes([zip[26], zip[27]]) as usize;
        let extra_len = u16::from_le_bytes([zip[28], zip[29]]) as usize;
        let data_start = 30 + name_len + extra_len;
        let mut changed = zip.clone();
        changed[data_start + 2] ^= 1;
        assert!(open(&changed, &release_for(&zip)).is_err(), "with the release's digest");
        assert!(
            open(&changed, &release_for(&changed)).is_err(),
            "with the changed file's digest"
        );
    }

    #[test]
    fn one_byte_less_is_refused() {
        let zip = good_zip();
        assert!(open(&zip[..zip.len() - 1], &release_for(&zip)).is_err());
    }

    #[test]
    fn a_release_with_the_digest_of_another_file_is_refused() {
        let zip = zip_of(&[("llm_mesh.exe", PROGRAM)], CompressionMethod::Stored);
        let other_program = vec![b'x'; PROGRAM.len()];
        let other = zip_of(&[("llm_mesh.exe", &other_program)], CompressionMethod::Stored);
        assert_eq!(zip.len(), other.len());
        assert!(open(&zip, &release_for(&other)).is_err());
    }

    #[test]
    fn a_zip_without_the_program_at_the_top_is_refused() {
        for files in [
            vec![("licenses.txt", LICENSES)],
            vec![("x/llm_mesh.exe", PROGRAM)],
            vec![("..\\llm_mesh.exe", PROGRAM)],
        ] {
            let zip = zip_of(&files, CompressionMethod::Deflated);
            assert!(open(&zip, &release_for(&zip)).is_err());
        }
    }

    #[test]
    fn a_size_that_differs_by_one_is_refused_even_with_the_right_digest() {
        let zip = good_zip();
        let right = release_for(&zip);
        for size in [right.size - 1, right.size + 1] {
            let release = Release { size, ..right.clone() };
            assert!(open(&zip, &release).is_err(), "size {size}");
        }
    }

    #[test]
    fn read_limited_counts_the_bytes_while_reading() {
        let data: &[u8] = b"0123456789";
        assert_eq!(read_limited(data, 10).unwrap().as_slice(), data);

        let more: &[u8] = b"0123456789x";
        assert!(read_limited(more, 10).is_err());
        assert!(read_limited(std::io::repeat(b'x'), 10).is_err());
    }

    #[test]
    fn a_program_over_the_unpacking_limit_is_refused() {
        let zip = good_zip();
        let limit = PROGRAM.len() as u64;
        assert!(unpack(&zip, limit).is_ok());
        assert!(unpack(&zip, limit - 1).is_err());

        // The limit counts the bytes unpacked, not the compressed zip.
        let big = vec![b'a'; 100_000];
        let zip = zip_of(&[("llm_mesh.exe", &big)], CompressionMethod::Deflated);
        assert!(zip.len() < 100_000);
        assert!(unpack(&zip, 99_999).is_err());
    }

    #[test]
    fn a_zip_that_states_less_does_not_make_an_oversized_program_fit() {
        let big = vec![b'a'; 1000];
        let mut zip = zip_of(&[("llm_mesh.exe", &big)], CompressionMethod::Deflated);
        let limit = 500;
        assert!(unpack(&zip, limit).is_err());
        set_claimed_uncompressed_size(&mut zip, 10);
        assert!(unpack(&zip, limit).is_err());
    }

    /// Makes the zip state less than it holds; the bytes themselves stay.
    fn set_claimed_uncompressed_size(zip: &mut [u8], claimed: u32) {
        let local = zip
            .windows(4)
            .position(|window| window == b"PK\x03\x04".as_slice())
            .unwrap();
        zip[local + 22..local + 26].copy_from_slice(&claimed.to_le_bytes());
        let central = zip
            .windows(4)
            .rposition(|window| window == b"PK\x01\x02".as_slice())
            .unwrap();
        zip[central + 24..central + 28].copy_from_slice(&claimed.to_le_bytes());
    }
}
