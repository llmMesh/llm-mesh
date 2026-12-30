//! Helpers shared by the tests of the update code: small stand-in programs and archives.

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::json;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::fetch::server::{self, StandIn};
use super::release::{asset_name, Program};
use super::Version;

/// How long a test waits for something that needs no network.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

/// The name of the stand-in program for the system, so that a script runs as one.
pub(crate) fn program_name() -> &'static str {
    if cfg!(windows) { "mesh ami.cmd" } else { "mesh ami" }
}

/// What a stand-in program that runs `lines` holds.
pub(crate) fn script_content(lines: &[String]) -> String {
    #[cfg(windows)]
    {
        format!("@echo off\r\n{}\r\n", lines.join("\r\n"))
    }
    #[cfg(not(windows))]
    {
        format!("#!/bin/sh\n{}\n", lines.join("\n"))
    }
}

/// Writes a stand-in program that runs `lines`.
pub(crate) fn script(path: &Path, lines: &[String]) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    let content = script_content(lines);
    fs::write(path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }
}

pub(crate) fn echo(text: &str) -> String {
    format!("echo {text}")
}

pub(crate) fn exit(code: i32) -> String {
    if cfg!(windows) { format!("exit /b {code}") } else { format!("exit {code}") }
}

pub(crate) fn log_args(file: &str) -> String {
    if cfg!(windows) {
        format!("echo %* > \"%~dp0{file}\"")
    } else {
        format!("printf '%s\\n' \"$*\" > \"$(dirname \"$0\")/{file}\"")
    }
}

pub(crate) fn spin() -> Vec<String> {
    if cfg!(windows) {
        vec![":spin".to_string(), "goto spin".to_string()]
    } else {
        vec!["while :; do :; done".to_string()]
    }
}

pub(crate) fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + PATIENCE;
    while Instant::now() < until {
        if done() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

pub(crate) fn read_args(path: &Path) -> Option<Vec<String>> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.split_whitespace().map(str::to_string).collect())
}

pub(crate) fn wait_args(path: &Path, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|text| text.to_string()).collect();
    wait_for(&format!("{} to say {expected:?}", path.display()), || {
        read_args(path).is_some_and(|args| args == expected)
    });
}

/// Builds a zip with files, as an archive of a release.
pub(crate) fn zip_of(files: &[(&str, &[u8])], method: CompressionMethod) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(method);
    for (name, data) in files {
        writer.start_file(*name, options).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// One entry of a tar archive, plain or not, for the tests of the Linux archive.
pub(crate) struct TarFile<'a> {
    pub(crate) name: &'a str,
    pub(crate) kind: u8,
    pub(crate) data: &'a [u8],
    pub(crate) link: Option<&'a str>,
}

pub(crate) fn file<'a>(name: &'a str, data: &'a [u8]) -> TarFile<'a> {
    TarFile { name, kind: b'0', data, link: None }
}

pub(crate) fn directory<'a>(name: &'a str) -> TarFile<'a> {
    TarFile { name, kind: b'5', data: &[], link: None }
}

pub(crate) fn symlink<'a>(name: &'a str, target: &'a str) -> TarFile<'a> {
    TarFile { name, kind: b'2', data: &[], link: Some(target) }
}

pub(crate) fn hardlink<'a>(name: &'a str, target: &'a str) -> TarFile<'a> {
    TarFile { name, kind: b'1', data: &[], link: Some(target) }
}

/// Builds a `.tar.gz` with `entries`, for the tests of the Linux archive.
pub(crate) fn tar_gz(entries: &[TarFile<'_>]) -> Vec<u8> {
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

/// The archive that a server release of `version` carries on this system.
pub(crate) fn server_archive(version: Version, program: &[u8]) -> Vec<u8> {
    if cfg!(windows) {
        zip_of(&[("llm-mesh-server.exe", program)], CompressionMethod::Deflated)
    } else {
        let folder = format!("llm-mesh-server-v{version}-linux-x64");
        tar_gz(&[
            directory(&format!("{folder}/")),
            file(&format!("{folder}/llm-mesh-server"), program),
        ])
    }
}

/// The JSON answer of a release whose server archive is `archive`.
pub(crate) fn release_json(version: Version, archive: &[u8]) -> Vec<u8> {
    let digest = Sha256::digest(archive);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    json!({
        "tag_name": format!("v{version}"),
        "draft": false,
        "prerelease": false,
        "assets": [{
            "name": asset_name(Program::Server, version),
            "size": archive.len() as u64,
            "digest": format!("sha256:{hex}"),
        }],
    })
    .to_string()
    .into_bytes()
}

/// A stand-in server that offers `version` with `archive`.
pub(crate) fn release_server(version: Version, archive: Vec<u8>) -> StandIn {
    let answer = release_json(version, &archive);
    StandIn::start(move |path, stream, _| {
        if path.starts_with("/repos/") {
            server::respond(stream, 200, "", &answer);
        } else {
            server::respond(stream, 200, "", &archive);
        }
    })
}
