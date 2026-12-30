//! The server's systemd file: the one in the package, the one in the design and the one in the page.

use std::fs;
use std::path::Path;

/// A file of the repository. Git on Windows may have checked it out with `\r\n` line ends.
fn read(path: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("read {path}: {e}"));
    text.replace("\r\n", "\n")
}

/// The body of the ```ini block that holds the server's unit file.
fn unit_block(text: &str) -> String {
    let start = text.find("```ini\n").expect("an ini block") + "```ini\n".len();
    let rest = &text[start..];
    let end = rest.find("\n```").expect("the end of the ini block");
    format!("{}\n", &rest[..end])
}

#[test]
fn the_systemd_file_in_the_package_is_the_one_in_the_design_and_the_page() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let package = read("package/llm-mesh-server.service");
    let page = read("site/src/content/docs/guides/server.md");
    // The design is not in the public repository, which leaves `docs/` out.
    let design = "docs/superpowers/specs/2026-12-29-server-cli-design.md";
    if root.join(design).exists() {
        assert_eq!(package, unit_block(&read(design)), "the package differs from the design");
    }
    assert_eq!(package, unit_block(&page), "the page differs from the package");
    assert!(package.ends_with('\n'), "the unit file ends with a line end");
}
