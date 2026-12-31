use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const DISCARDS: &str =
    "fn risky() -> Result<i64, string> { Ok(1) }\n\nfn main() {\n    risky();\n    print(\"ran\");\n}\n";

fn paco(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_paco"))
        .args(args)
        .current_dir(dir)
        .env("PACO_CACHE", dir.join("cache"))
        .output()
        .expect("paco should start")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn deny_warnings_fails_each_command_that_compiles() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("main.paco"), DISCARDS).unwrap();
    fs::write(
        dir.join("warns_test.paco"),
        "fn risky() -> Result<i64, string> { Ok(1) }\n\n#[test]\nfn a() { risky(); }\n",
    )
    .unwrap();

    // The cached build of the plain run must not answer the strict one.
    let plain = paco(dir, &["run", "main.paco"]);
    assert!(plain.status.success(), "{}", stderr(&plain));
    assert_eq!(plain.stdout, b"ran\n");
    assert!(stderr(&plain).contains("PACO-L0007"), "{}", stderr(&plain));

    for args in [&["check", "main.paco"][..], &["build", "main.paco"], &["run", "main.paco"], &["test"]] {
        let strict: Vec<&str> = args.iter().copied().chain(["--deny-warnings"]).collect();
        let output = paco(dir, &strict);
        assert_eq!(output.status.code(), Some(1), "{strict:?}: {}", stderr(&output));
        assert!(output.stdout.is_empty(), "{strict:?} ran the program");
        assert!(stderr(&output).contains("PACO-L0007"), "{strict:?}: {}", stderr(&output));
    }
    assert!(!dir.join("main").with_extension(std::env::consts::EXE_EXTENSION).exists(), "a binary was written");
    assert!(paco(dir, &["test"]).status.success());
}

#[test]
fn json_names_the_lint() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.paco"), DISCARDS).unwrap();
    let output = paco(root.path(), &["check", "main.paco", "--json", "--deny-warnings"]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<serde_json::Value> = stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(lines[1]["lint"], "unhandled_result");
    assert_eq!(lines.last().unwrap()["ok"], false);
    assert_eq!(lines.last().unwrap()["warnings"], 1);
}

/// A module that a program imports has its own project to fix its lints in.
#[test]
fn a_projects_own_modules_are_linted_and_the_standard_library_has_no_warning() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("other.paco"),
        "pub fn risky() -> Result<i64, string> { Ok(1) }\n\npub fn lose() { risky(); }\n",
    )
    .unwrap();
    fs::write(root.path().join("main.paco"), "use other;\n\nfn main() { other::lose(); }\n").unwrap();
    let output = paco(root.path(), &["check", "main.paco"]);
    assert_eq!(stderr(&output).matches("PACO-L0007").count(), 1, "{}", stderr(&output));

    let stdlib = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib");
    for dir in [stdlib.clone(), stdlib.join("core")] {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "paco") {
                let output = paco(root.path(), &["check", "--deny-warnings", path.to_str().unwrap()]);
                assert!(output.status.success(), "{}: {}", path.display(), stderr(&output));
            }
        }
    }
}
