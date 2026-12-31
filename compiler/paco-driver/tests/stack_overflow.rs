use std::fmt::Write;
use std::path::Path;
use std::process::{Command, Output};

const MESSAGE: &str = "fatal: stack overflow in a task (stack size ";

/// `deep` recurses before it touches any of its 1200 locals, so nothing but a
/// stack probe reaches the guard page when the frame steps over it.
fn large_frames() -> String {
    let mut source = String::from(
        "module main;\n\nfn deep(n: i64) -> i64 {\n    let mut sum = if n == 0 { 0 } else { deep(n - 1) };\n",
    );
    for i in 0..1200 {
        writeln!(source, "    let v{i} = sum + {i};").expect("a string takes any text");
    }
    for i in 0..1200 {
        writeln!(source, "    sum += v{i};").expect("a string takes any text");
    }
    source.push_str("    sum\n}\n\nfn main() {\n    let _ = (spawn deep(100000000)).join();\n}\n");
    source
}

fn build(dir: &Path, source: &str, flags: &[&str]) -> std::path::PathBuf {
    let input = dir.join("main.paco");
    std::fs::write(&input, source).expect("the temporary directory is writable");
    let mut command = Command::new(env!("CARGO_BIN_EXE_paco"));
    let output = command.arg("build").args(flags).arg(&input).output().expect("paco runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    input.with_extension(std::env::consts::EXE_EXTENSION)
}

fn assert_overflow(output: &Output, context: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(MESSAGE), "{context}: {:?}: {stderr}", output.status);
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&output.status),
        paco_test_harness::process::signal_number("SIGABRT"),
        "{context}"
    );
    #[cfg(windows)]
    assert_eq!(output.status.code(), Some(0xC000_00FD_u32 as i32), "{context}");
}

#[test]
fn a_frame_larger_than_the_guard_page_does_not_step_over_it() {
    let source = large_frames();
    for flags in crate::backend_flag_sets() {
        let dir = tempfile::tempdir().unwrap();
        let binary = build(dir.path(), &source, flags);
        // Each size puts the guard page at another offset into the frame that reaches it.
        for pages in 16..24 {
            let size = (pages * 4096).to_string();
            let output = Command::new(&binary).env("PACO_TASK_STACK", &size).output().unwrap();
            assert_overflow(&output, &format!("{flags:?}, {size} bytes"));
        }
    }
}

#[test]
fn paco_run_rejects_an_invalid_task_stack_size() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.paco");
    std::fs::write(&input, "module main;\n\nfn main() {}\n").unwrap();
    let output =
        Command::new(env!("CARGO_BIN_EXE_paco")).arg("run").arg(&input).env("PACO_TASK_STACK", "abc").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim_end(),
        "PACO_TASK_STACK: expected a number of bytes >= 65536"
    );
}
