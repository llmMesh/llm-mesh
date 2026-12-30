//! The archive that holds a release: its program and, if there, its licenses.

use std::ffi::OsStr;
use std::io::{self, Cursor, Read};
use std::path::{Component, Path};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tar::Archive;
use zip::ZipArchive;
use zip::result::ZipError;

use super::Version;
use super::release::{Program, Release};

/// The largest program that is unpacked from an archive, 200 MB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const MAX_PROGRAM: u64 = 200 * 1024 * 1024;

/// The largest that a Linux archive may unpack to in all, 400 MB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const MAX_STREAM: u64 = 400 * 1024 * 1024;

/// What is taken out of a release's archive.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct Package {
    pub program: Vec<u8>,
    pub licenses: Option<Vec<u8>>,
}

/// The archive is not the one that the release describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct BadPackage;

/// Checks the archive against the release, then takes its program and licenses.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn open(archive: &[u8], release: &Release, program: Program) -> Result<Package, BadPackage> {
    if archive.len() as u64 != release.size {
        return Err(BadPackage);
    }
    let sha256: [u8; 32] = Sha256::digest(archive).into();
    if sha256 != release.sha256 {
        return Err(BadPackage);
    }
    match program {
        Program::Window => unpack_zip(archive, Program::Window, MAX_PROGRAM),
        Program::Server if cfg!(target_os = "windows") => {
            unpack_zip(archive, Program::Server, MAX_PROGRAM)
        }
        Program::Server => unpack_tar(archive, release.version, MAX_PROGRAM, MAX_STREAM),
    }
}

/// Unpacks the program and, if there, the licenses from a zip.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn unpack_zip(zip: &[u8], program: Program, limit: u64) -> Result<Package, BadPackage> {
    let name = program_file(program);
    let mut archive = ZipArchive::new(Cursor::new(zip)).map_err(|_| BadPackage)?;
    let program = {
        let file = archive.by_name(name).map_err(|_| BadPackage)?;
        read_limited(file, limit)?
    };
    let licenses = match archive.by_name("licenses.txt") {
        Ok(file) => Some(read_limited(file, limit)?),
        Err(ZipError::FileNotFound) => None,
        Err(_) => return Err(BadPackage),
    };
    Ok(Package { program, licenses })
}

/// The name of the program inside a Windows zip.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn program_file(program: Program) -> &'static str {
    match program {
        Program::Window => "llm_mesh.exe",
        Program::Server => "llm-mesh-server.exe",
    }
}

/// Takes the program and, if there, the licenses from the Linux archive of `version`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn unpack_tar(
    archive: &[u8],
    version: Version,
    program_limit: u64,
    stream_limit: u64,
) -> Result<Package, BadPackage> {
    let folder = format!("llm-mesh-server-v{version}-linux-x64");
    let program_path = Path::new(&folder).join("llm-mesh-server");
    let licenses_path = Path::new(&folder).join("licenses.txt");
    let reader = Counted { inner: GzDecoder::new(Cursor::new(archive)), limit: stream_limit, seen: 0 };
    let mut tar = Archive::new(reader);
    let mut program = None;
    let mut licenses = None;
    let entries = tar.entries().map_err(|_| BadPackage)?;
    for entry in entries {
        let mut entry = entry.map_err(|_| BadPackage)?;
        let path = entry.path().map_err(|_| BadPackage)?.into_owned();
        if !under_folder(&path, &folder) {
            return Err(BadPackage);
        }
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() {
            return Err(BadPackage);
        }
        if path == program_path {
            if program.is_some() {
                return Err(BadPackage);
            }
            program = Some(read_limited(&mut entry, program_limit)?);
        } else if path == licenses_path {
            if licenses.is_some() {
                return Err(BadPackage);
            }
            licenses = Some(read_limited(&mut entry, program_limit)?);
        } else {
            let mut sink = io::sink();
            io::copy(&mut entry, &mut sink).map_err(|_| BadPackage)?;
        }
    }
    // The limit covers the whole unpacked stream, including what comes after the last entry.
    let mut reader = tar.into_inner();
    io::copy(&mut reader, &mut io::sink()).map_err(|_| BadPackage)?;
    let program = program.ok_or(BadPackage)?;
    Ok(Package { program, licenses })
}

/// Whether `path` is the folder itself or a plain name under it, with no `..` or root.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn under_folder(path: &Path, folder: &str) -> bool {
    let mut components = path.components();
    match components.next() {
        Some(Component::Normal(first)) if first == OsStr::new(folder) => {}
        _ => return false,
    }
    components.all(|component| matches!(component, Component::Normal(_)))
}

/// Reads bytes and refuses a stream longer than `limit`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
struct Counted<R> {
    inner: R,
    limit: u64,
    seen: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.seen = self.seen.saturating_add(read as u64);
        if self.seen > self.limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "archive too large"));
        }
        Ok(read)
    }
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

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use sha2::{Digest, Sha256};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::update::Version;
    use crate::update::release::Release;

    const PROGRAM: &[u8] = b"MZ the program that the release holds";
    const LICENSES: &[u8] = b"MIT License\n";
    const VERSION: Version = Version { major: 0, minor: 1, patch: 0 };

    fn zip_of(files: &[(&str, &[u8])], method: CompressionMethod) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(method);
        for (name, data) in files {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn release_for(archive: &[u8]) -> Release {
        release_for_version(archive, VERSION)
    }

    fn release_for_version(archive: &[u8], version: Version) -> Release {
        Release {
            version,
            size: archive.len() as u64,
            sha256: Sha256::digest(archive).into(),
        }
    }

    fn good_zip(program: Program) -> Vec<u8> {
        zip_of(
            &[(program_file(program), PROGRAM), ("licenses.txt", LICENSES)],
            CompressionMethod::Deflated,
        )
    }

    #[test]
    fn a_good_zip_gives_the_program_and_the_licenses() {
        for program in [Program::Window, Program::Server] {
            let zip = good_zip(program);
            let package = unpack_zip(&zip, program, MAX_PROGRAM).unwrap();
            assert_eq!(package.program.as_slice(), PROGRAM, "{program:?}");
            assert_eq!(package.licenses.as_deref(), Some(LICENSES), "{program:?}");
        }
    }

    #[test]
    fn open_reads_the_zip_of_the_window() {
        let zip = good_zip(Program::Window);
        let package = open(&zip, &release_for(&zip), Program::Window).unwrap();
        assert_eq!(package.program.as_slice(), PROGRAM);
        assert_eq!(package.licenses.as_deref(), Some(LICENSES));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn open_reads_the_server_zip_on_windows() {
        let zip = good_zip(Program::Server);
        let package = open(&zip, &release_for(&zip), Program::Server).unwrap();
        assert_eq!(package.program.as_slice(), PROGRAM);
    }

    #[test]
    fn a_zip_without_licenses_gives_none_for_them() {
        for program in [Program::Window, Program::Server] {
            let zip = zip_of(
                &[(program_file(program), PROGRAM)],
                CompressionMethod::Deflated,
            );
            let package = unpack_zip(&zip, program, MAX_PROGRAM).unwrap();
            assert_eq!(package.program.as_slice(), PROGRAM, "{program:?}");
            assert_eq!(package.licenses, None, "{program:?}");
        }
    }

    #[test]
    fn one_changed_byte_is_refused() {
        let zip = good_zip(Program::Window);
        let name_len = u16::from_le_bytes([zip[26], zip[27]]) as usize;
        let extra_len = u16::from_le_bytes([zip[28], zip[29]]) as usize;
        let data_start = 30 + name_len + extra_len;
        let mut changed = zip.clone();
        changed[data_start + 2] ^= 1;
        assert!(open(&changed, &release_for(&zip), Program::Window).is_err(), "with the release's digest");
        assert!(
            open(&changed, &release_for(&changed), Program::Window).is_err(),
            "with the changed file's digest"
        );
    }

    #[test]
    fn one_byte_less_is_refused() {
        let zip = good_zip(Program::Window);
        assert!(open(&zip[..zip.len() - 1], &release_for(&zip), Program::Window).is_err());
    }

    #[test]
    fn a_release_with_the_digest_of_another_file_is_refused() {
        let zip = zip_of(&[("llm_mesh.exe", PROGRAM)], CompressionMethod::Stored);
        let other_program = vec![b'x'; PROGRAM.len()];
        let other = zip_of(&[("llm_mesh.exe", &other_program)], CompressionMethod::Stored);
        assert_eq!(zip.len(), other.len());
        assert!(open(&zip, &release_for(&other), Program::Window).is_err());
    }

    #[test]
    fn a_zip_without_the_program_at_the_top_is_refused() {
        for program in [Program::Window, Program::Server] {
            let name = program_file(program);
            let nested = format!("x/{name}");
            let escaped = format!("..\\{name}");
            for files in [
                vec![("licenses.txt", LICENSES)],
                vec![(nested.as_str(), PROGRAM)],
                vec![(escaped.as_str(), PROGRAM)],
            ] {
                let zip = zip_of(&files, CompressionMethod::Deflated);
                assert!(unpack_zip(&zip, program, MAX_PROGRAM).is_err(), "{program:?}");
            }
        }
    }

    #[test]
    fn a_size_that_differs_by_one_is_refused_even_with_the_right_digest() {
        let zip = good_zip(Program::Window);
        let right = release_for(&zip);
        for size in [right.size - 1, right.size + 1] {
            let release = Release { size, ..right.clone() };
            assert!(
                open(&zip, &release, Program::Window).is_err(),
                "size {size}"
            );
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
        for program in [Program::Window, Program::Server] {
            let zip = good_zip(program);
            let limit = PROGRAM.len() as u64;
            assert!(unpack_zip(&zip, program, limit).is_ok());
            assert!(unpack_zip(&zip, program, limit - 1).is_err());

            // The limit counts the bytes unpacked, not the compressed zip.
            let big = vec![b'a'; 100_000];
            let zip = zip_of(
                &[(program_file(program), &big)],
                CompressionMethod::Deflated,
            );
            assert!(zip.len() < 100_000);
            assert!(unpack_zip(&zip, program, 99_999).is_err());
        }
    }

    #[test]
    fn a_zip_that_states_less_does_not_make_an_oversized_program_fit() {
        let big = vec![b'a'; 1000];
        let mut zip = zip_of(&[("llm_mesh.exe", &big)], CompressionMethod::Deflated);
        let limit = 500;
        assert!(unpack_zip(&zip, Program::Window, limit).is_err());
        set_claimed_uncompressed_size(&mut zip, 10);
        assert!(unpack_zip(&zip, Program::Window, limit).is_err());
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

    struct TarFile<'a> {
        name: &'a str,
        kind: u8,
        data: &'a [u8],
        link: Option<&'a str>,
    }

    fn file<'a>(name: &'a str, data: &'a [u8]) -> TarFile<'a> {
        TarFile { name, kind: b'0', data, link: None }
    }

    fn directory<'a>(name: &'a str) -> TarFile<'a> {
        TarFile { name, kind: b'5', data: &[], link: None }
    }

    fn symlink<'a>(name: &'a str, target: &'a str) -> TarFile<'a> {
        TarFile { name, kind: b'2', data: &[], link: Some(target) }
    }

    fn hardlink<'a>(name: &'a str, target: &'a str) -> TarFile<'a> {
        TarFile { name, kind: b'1', data: &[], link: Some(target) }
    }

    fn folder() -> String {
        format!("llm-mesh-server-v{VERSION}-linux-x64")
    }

    fn program_path() -> String {
        format!("{}/llm-mesh-server", folder())
    }

    fn tar_gz(entries: &[TarFile<'_>]) -> Vec<u8> {
        let mut tar = Vec::new();
        for entry in entries {
            let mut header = [0u8; 512];
            header[..entry.name.len()].copy_from_slice(entry.name.as_bytes());
            header[100..108].copy_from_slice(b"0000755\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size = format!("{:011o}\0", entry.data.len());
            header[124..136].copy_from_slice(size.as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            header[148..156].copy_from_slice(b"        ");
            header[156] = entry.kind;
            if let Some(link) = entry.link {
                header[157..157 + link.len()].copy_from_slice(link.as_bytes());
            }
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
            let checksum = format!("{sum:06o}\0 ");
            header[148..156].copy_from_slice(checksum.as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(entry.data);
            let padding = (512 - entry.data.len() % 512) % 512;
            tar.extend(std::iter::repeat_n(0u8, padding));
        }
        tar.extend_from_slice(&[0u8; 1024]);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar).unwrap();
        encoder.finish().unwrap()
    }

    fn good_tar() -> Vec<u8> {
        tar_gz(&[
            directory(&format!("{}/", folder())),
            file(&program_path(), PROGRAM),
            file(&format!("{}/licenses.txt", folder()), LICENSES),
        ])
    }

    #[test]
    fn a_good_tar_gives_the_program_and_the_licenses() {
        let tar = good_tar();
        let package = unpack_tar(&tar, VERSION, MAX_PROGRAM, MAX_STREAM).unwrap();
        assert_eq!(package.program.as_slice(), PROGRAM);
        assert_eq!(package.licenses.as_deref(), Some(LICENSES));
    }

    #[test]
    fn a_tar_without_licenses_gives_none_for_them() {
        let tar = tar_gz(&[file(&program_path(), PROGRAM)]);
        let package = unpack_tar(&tar, VERSION, MAX_PROGRAM, MAX_STREAM).unwrap();
        assert_eq!(package.program.as_slice(), PROGRAM);
        assert_eq!(package.licenses, None);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn open_reads_the_server_tar_on_linux() {
        let tar = good_tar();
        let release = release_for(&tar);
        let package = open(&tar, &release, Program::Server).unwrap();
        assert_eq!(package.program.as_slice(), PROGRAM);
        assert_eq!(package.licenses.as_deref(), Some(LICENSES));
        assert!(open(&tar[..tar.len() - 1], &release, Program::Server).is_err());
    }

    #[test]
    fn a_tar_with_a_link_of_the_program_name_is_refused() {
        let path = program_path();
        for entry in [symlink(&path, "elsewhere"), hardlink(&path, "elsewhere")] {
            let tar = tar_gz(&[entry]);
            assert!(
                unpack_tar(&tar, VERSION, MAX_PROGRAM, MAX_STREAM).is_err(),
                "a link at the program's path was followed"
            );
        }
    }

    #[test]
    fn a_tar_with_a_parent_or_absolute_name_is_refused() {
        let folder = folder();
        let names = [
            format!("{folder}/../llm-mesh-server"),
            format!("../llm-mesh-server"),
            format!("/{folder}/llm-mesh-server"),
            format!("{folder}/../../llm-mesh-server"),
        ];
        for name in names {
            let tar = tar_gz(&[file(&name, PROGRAM)]);
            assert!(
                unpack_tar(&tar, VERSION, MAX_PROGRAM, MAX_STREAM).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn a_tar_with_a_second_folder_is_refused() {
        for extra in [file("other/file", b"x"), directory("other/")] {
            let tar = tar_gz(&[file(&program_path(), PROGRAM), extra]);
            assert!(
                unpack_tar(&tar, VERSION, MAX_PROGRAM, MAX_STREAM).is_err(),
                "a second folder was accepted"
            );
        }
        let wrong = format!("{}-other/llm-mesh-server", folder());
        let tar = tar_gz(&[file(&wrong, PROGRAM)]);
        assert!(unpack_tar(&tar, VERSION, MAX_PROGRAM, MAX_STREAM).is_err());
    }

    #[test]
    fn a_tar_over_200_mb_or_unpacking_past_400_mb_is_refused() {
        assert_eq!(MAX_PROGRAM, 200 * 1024 * 1024);
        assert_eq!(MAX_STREAM, 400 * 1024 * 1024);

        let data = vec![b'a'; 1000];
        let tar = tar_gz(&[file(&program_path(), &data)]);
        assert!(unpack_tar(&tar, VERSION, 1000, MAX_STREAM).is_ok());
        assert!(unpack_tar(&tar, VERSION, 999, MAX_STREAM).is_err());

        // The tar stream itself, with its headers and padding, is counted.
        let small = tar_gz(&[file(&program_path(), PROGRAM)]);
        assert!(unpack_tar(&small, VERSION, MAX_PROGRAM, 2048).is_ok());
        assert!(unpack_tar(&small, VERSION, MAX_PROGRAM, 2047).is_err());
    }
}
