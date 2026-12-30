//! Gives the version of the compiler to the context `runtime` of each event.

use std::env;
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let compiler = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(compiler).arg("--version").output();
    // For example `rustc 1.88.0 (6b00bc388 2025-06-23)`.
    let text = output.map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    let version = text.ok().and_then(|text| text.split(' ').nth(1).map(str::to_owned));
    println!(
        "cargo::rustc-env=MOTHTRAP_RUSTC_VERSION={}",
        version.unwrap_or_default().trim()
    );
}
