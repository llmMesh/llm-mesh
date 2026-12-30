//! Gives the program its icon and its properties on Windows.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=package/app.rc");
    println!("cargo:rerun-if-changed=package/server.rc");
    println!("cargo:rerun-if-changed=package/app.ico");
    // Of the target: the build itself may run elsewhere.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // .cargo/config.toml asks for it, but loses to a RUSTFLAGS variable without a word. The program
    // would run here and fail on a new Windows.
    let features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && !features.split(',').any(|feature| feature == "crt-static")
    {
        panic!(
            "the C++ runtime would not be inside the program: build in the folder of the \
             repository, so that .cargo/config.toml counts, and without a RUSTFLAGS variable, or \
             with `-C target-feature=+crt-static` in it"
        );
    }
    let of_package = |name: &str| env::var(name).expect("cargo sets it");
    let numbers = ["MAJOR", "MINOR", "PATCH"];
    let numbers = numbers.map(|part| of_package(&format!("CARGO_PKG_VERSION_{part}")));
    let version = [
        format!("VERSION_NUMBERS={},0", numbers.join(",")),
        format!("VERSION_TEXT=\"{}\"", of_package("CARGO_PKG_VERSION")),
    ];
    embed_resource::compile_for("package/app.rc", ["llm_mesh"], &version)
        .manifest_required()
        .unwrap();
    embed_resource::compile_for("package/server.rc", ["llm-mesh-server"], &version)
        .manifest_required()
        .unwrap();
}
