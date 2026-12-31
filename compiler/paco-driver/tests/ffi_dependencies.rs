//! `ffi` in `paco.mod` lists the dependencies allowed to contain `extern` or
//! `unsafe` (#367).

use std::{fs, process::Command};

use crate::scratch;

const FASTLIB: &str = "module fastlib;

extern \"C\" {
    fn getpid() -> i32;
}

pub fn add(a: i64, b: i64) -> i64 {
    let pid = unsafe { getpid() };
    a + b + (pid as i64) * 0
}
";

const MAIN: &str = "module app;\n\nuse example.com/team/fastlib;\n\nfn main() {\n    print(fastlib::add(2, 3));\n}\n";

const DEPENDENCY: &str = "\n[dependencies]\n\"example.com/team/fastlib\" = { path = \"fastlib\" }\n";

const TRUSTED: &str = "ffi = [\"example.com/team/fastlib\"]\n";

/// A project whose `main.paco` calls `fastlib::add`, with `source` as the
/// dependency and `fields` in its `paco.mod`.
fn project(name: &str, source: &str, fields: &str) -> scratch::Scratch {
    let dir = scratch::dir(name);
    fs::create_dir_all(dir.join("fastlib/src")).expect("the project should be writable");
    fs::write(dir.join("fastlib/src/fastlib.paco"), source).expect("the project should be writable");
    fs::write(dir.join("main.paco"), MAIN).expect("the project should be writable");
    write_manifest(&dir, fields);
    dir
}

fn write_manifest(dir: &std::path::Path, fields: &str) {
    fs::write(dir.join("paco.mod"), format!("module = \"app\"\n{fields}{DEPENDENCY}"))
        .expect("the project should be writable");
}

/// The exit status and stderr of `paco <command>` on the project's `main.paco`.
fn paco(command: &str, dir: &std::path::Path) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg(command)
        .arg(dir.join("main.paco"))
        .env("PACO_CACHE", dir.join("cache"))
        .output()
        .expect("paco binary should run");
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn a_dependency_with_native_code_needs_an_entry() {
    let dir = project("ffi_unlisted", FASTLIB, "");
    let (status, stderr) = paco("check", &dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.starts_with("error[PACO-E1010]"), "{stderr}");
    assert!(stderr.contains("fastlib.paco:3:1: `example.com/team/fastlib` uses `extern` or `unsafe`"), "{stderr}");
    assert!(stderr.contains("add \"example.com/team/fastlib\" to `ffi` in paco.mod"), "{stderr}");

    write_manifest(&dir, TRUSTED);
    assert_eq!(paco("check", &dir), (Some(0), String::new()));
}

#[test]
fn only_tokens_count_wherever_they_are() {
    for (name, source, status) in [
        ("ffi_plain", "module fastlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n", 0),
        (
            "ffi_words",
            "module fastlib;\n\n// unsafe extern\npub fn add(a: i64, b: i64) -> i64 {\n    let word = \"unsafe\";\n    a + b\n}\n",
            0,
        ),
        (
            "ffi_quote",
            "module fastlib;\n\npub comptime fn read() -> Code {\n    quote { unsafe { 1 } }\n}\n\npub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n",
            1,
        ),
    ] {
        let (found, stderr) = paco("check", &project(name, source, ""));
        assert_eq!(found, Some(status), "{name}: {stderr}");
        assert_eq!(stderr.contains("PACO-E1010"), status == 1, "{name}: {stderr}");
    }
}

#[test]
fn a_dependency_cannot_grant_trust() {
    let middle = "module middle;\n\nuse example.com/team/fastlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    fastlib::add(a, b)\n}\n";
    let dir = project("ffi_transitive", FASTLIB, "");
    fs::create_dir_all(dir.join("middle/src")).unwrap();
    fs::write(dir.join("middle/src/middle.paco"), middle).unwrap();
    fs::write(
        dir.join("middle/paco.mod"),
        format!(
            "module = \"example.com/team/middle\"\n{TRUSTED}{}",
            DEPENDENCY.replace("\"fastlib\"", "\"../fastlib\"")
        ),
    )
    .unwrap();
    fs::write(dir.join("main.paco"), MAIN.replace("fastlib", "middle")).unwrap();
    let manifest = fs::read_to_string(dir.join("paco.mod")).unwrap();
    fs::write(dir.join("paco.mod"), format!("{manifest}\"example.com/team/middle\" = {{ path = \"middle\" }}\n"))
        .unwrap();

    let (status, stderr) = paco("check", &dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert_eq!(stderr.matches("PACO-E1010").count(), 1, "{stderr}");
    assert!(stderr.contains("`example.com/team/fastlib` uses"), "{stderr}");
}

#[test]
fn an_entry_outside_the_dependencies_is_a_malformed_manifest() {
    let dir = project("ffi_unknown", FASTLIB, "ffi = [\"example.com/team/other\"]\n");
    let (status, stderr) = paco("check", &dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains("`ffi` field names `example.com/team/other`"), "{stderr}");
}

#[test]
fn removing_the_entry_stops_the_cached_binary() {
    let dir = project("ffi_cached", FASTLIB, TRUSTED);
    assert_eq!(paco("run", &dir), (Some(0), String::new()));
    write_manifest(&dir, "");
    let (status, stderr) = paco("run", &dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains("PACO-E1010"), "{stderr}");
}
