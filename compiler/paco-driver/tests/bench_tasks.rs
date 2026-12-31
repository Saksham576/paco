use std::path::Path;
use std::process::Command;

/// `cargo test -p paco-driver --release --test main bench_tasks -- --ignored --nocapture`
#[test]
#[ignore]
fn resident_memory_of_an_idle_task() {
    let dir = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/bench/task_memory.paco");
    let input = dir.path().join("task_memory.paco");
    std::fs::copy(source, &input).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_paco")).args(["build", "--release"]).arg(&input).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    for tasks in ["10000", "100000"] {
        let output = Command::new(input.with_extension("")).arg(tasks).output().unwrap();
        assert!(output.status.success(), "{tasks} tasks: {}", String::from_utf8_lossy(&output.stderr));
        println!("{tasks} idle tasks: {} bytes each", String::from_utf8_lossy(&output.stdout).trim());
    }
}
