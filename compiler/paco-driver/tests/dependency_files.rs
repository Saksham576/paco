//! A dependency's module is every file of its `src/` that declares its name.

use std::{fs, process::Command};

use crate::scratch;

const MAIN: &str = "module app;

use example.com/team/shapes;
use example.com/team/shapes/units;

fn main() {
    print(shapes::area(2, 3) + units::one());
}
";

const FILES: [(&str, &str); 6] = [
    ("app/paco.mod", "module = \"app\"\n\n[dependencies]\n\"example.com/team/shapes\" = { path = \"../shapes\" }\n"),
    ("app/main.paco", MAIN),
    ("shapes/src/shapes.paco", "module shapes;\n\npub fn area(w: i64, h: i64) -> i64 {\n    times(w, h)\n}\n"),
    ("shapes/src/times.paco", "// Multiplies.\nmodule shapes;\n\nfn times(a: i64, b: i64) -> i64 {\n    a * b\n}\n"),
    ("shapes/src/units.paco", "module units;\n\npub fn one() -> i64 {\n    1\n}\n"),
    ("shapes/src/times_test.paco", "module shapes;\n\nthis is not read\n"),
];

fn project(name: &str) -> scratch::Scratch {
    let dir = scratch::dir(name);
    for (path, text) in FILES {
        write(&dir, path, text);
    }
    dir
}

fn write(dir: &std::path::Path, path: &str, text: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().expect("a file has a directory")).expect("the project should be writable");
    fs::write(path, text).expect("the project should be writable");
}

/// The stdout and stderr of `paco <command>` on the project.
fn paco(command: &str, dir: &std::path::Path) -> (String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg(command)
        .arg(dir.join("app/main.paco"))
        .env("PACO_CACHE", dir.join("cache"))
        .output()
        .expect("paco binary should run");
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (text(output.stdout), text(output.stderr))
}

#[test]
fn a_dependency_can_have_many_files() {
    let dir = project("dependency_files");
    assert_eq!(paco("run", &dir), ("7\n".to_string(), String::new()));

    // The one that isn't the main file counts for the cache as much.
    write(&dir, "shapes/src/times.paco", "module shapes;\n\nfn times(a: i64, b: i64) -> i64 {\n    a * b * 10\n}\n");
    assert_eq!(paco("run", &dir), ("61\n".to_string(), String::new()));
}

#[test]
fn native_code_in_any_file_of_a_dependency_is_reported() {
    let dir = project("dependency_files_ffi");
    write(
        &dir,
        "shapes/src/times.paco",
        "module shapes;\n\nfn times(a: i64, b: i64) -> i64 {\n    unsafe { a * b }\n}\n",
    );
    let (_, stderr) = paco("check", &dir);
    assert!(stderr.starts_with("error[PACO-E1010]"), "{stderr}");
    assert!(stderr.contains("times.paco:4:5"), "{stderr}");
}
