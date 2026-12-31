//! `unstable` in `paco.mod` turns on the features that may still change (#292).

use std::{fs, path::Path, process::Command};

use crate::scratch;

const USES_ONE: &str = "module app;\n\n#[unstable_test]\nfn main() {}\n";

/// A project with `source` as its `main.paco` and `fields` in its `paco.mod`.
fn project(name: &str, source: &str, fields: &str) -> scratch::Scratch {
    let dir = scratch::dir(name);
    fs::create_dir_all(dir.join("lib/src")).expect("the project should be writable");
    fs::write(dir.join("main.paco"), source).expect("the project should be writable");
    write_manifest(&dir, fields);
    dir
}

fn write_manifest(dir: &Path, fields: &str) {
    fs::write(dir.join("paco.mod"), format!("module = \"app\"\n{fields}")).expect("the project should be writable");
}

fn check(dir: &Path) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_paco"))
        .args(["check", "main.paco"])
        .current_dir(dir)
        .env("PACO_CACHE", dir.join("cache"))
        .output()
        .expect("paco binary should run");
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn a_project_turns_a_feature_on_by_name() {
    let dir = project("unstable_entry", USES_ONE, "");
    let (status, stderr) = check(&dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.starts_with("error[PACO-E1008] main.paco:3:1: `test-unstable` is an unstable feature"), "{stderr}");
    assert!(stderr.contains("add `unstable = [\"test-unstable\"]` to paco.mod"), "{stderr}");

    write_manifest(&dir, "unstable = [\"test-unstable\"]\n");
    assert_eq!(check(&dir), (Some(0), String::new()));

    fs::remove_file(dir.join("paco.mod")).unwrap();
    let (status, stderr) = check(&dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains("only a project can turn one on"), "{stderr}");
}

#[test]
fn an_unknown_feature_is_reported_where_paco_mod_names_it() {
    let dir =
        project("unstable_unknown", "module app;\n\nfn main() {}\n", "unstable = [\"test-unstable\", \"nope\"]\n");
    let (status, stderr) = check(&dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.starts_with("error[PACO-E1009] "), "{stderr}");
    assert!(stderr.contains("paco.mod:2:30: this version of Paco has no unstable feature `nope`"), "{stderr}");

    write_manifest(&dir, "unstable = \"test-unstable\"\n");
    let (status, stderr) = check(&dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains("`unstable` field must be an array of strings"), "{stderr}");
}

#[test]
fn a_dependency_that_uses_a_feature_needs_it_in_the_programs_own_list() {
    let main = "module app;\n\nuse example.com/team/lib;\n\nfn main() { lib::f(); }\n";
    let dependency = "[dependencies]\n\"example.com/team/lib\" = { path = \"lib\" }\n";
    let dir = project("unstable_dependency", main, dependency);
    fs::write(dir.join("lib/src/lib.paco"), "module lib;\n\n#[unstable_test]\npub fn f() {}\n").unwrap();
    fs::write(dir.join("lib/paco.mod"), "module = \"example.com/team/lib\"\nunstable = [\"test-unstable\"]\n").unwrap();
    let (status, stderr) = check(&dir);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.starts_with("error[PACO-E1008] "), "{stderr}");
    assert!(stderr.contains("`example.com/team/lib` uses the unstable feature `test-unstable`"), "{stderr}");

    write_manifest(&dir, &format!("unstable = [\"test-unstable\"]\n{dependency}"));
    assert_eq!(check(&dir), (Some(0), String::new()));
}
