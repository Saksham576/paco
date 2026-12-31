//! Builds every compiled conformance program with AddressSanitizer and runs
//! it the way the conformance runner does, in a copy of its case directory
//! with the case's `input.stdin` piped in: any leak, double free or
//! use-after-free fails the test. A task that panics runs its drops (#144),
//! so a program that exits 0 is leak-checked even when its tasks panic; one
//! that exits otherwise is checked for memory errors alone.

use std::fs;
use std::path::Path;
use std::process::Command;

use paco_test_harness::{GoldenStatus, GoldenTest, TestKind, discover_golden_tests};

fn address_sanitizer_available(scratch: &Path) -> bool {
    if std::env::var("PACO_SKIP_LEAK_CHECK").is_ok_and(|value| !value.is_empty()) {
        eprintln!("skipping: PACO_SKIP_LEAK_CHECK is set (CI runs this check on Linux x86_64)");
        return false;
    }
    let source = scratch.join("probe.c");
    fs::write(&source, "int main(void) { return 0; }\n").expect("probe source should be writable");
    Command::new("cc")
        .arg("-fsanitize=address")
        .arg(&source)
        .arg("-o")
        .arg(scratch.join("probe"))
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn compiled_conformance_programs_free_everything_exactly_once() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = crate::scratch::dir("leak-check");
    if !address_sanitizer_available(&scratch) {
        eprintln!("skipping: the C toolchain has no AddressSanitizer");
        return;
    }

    let conformance = manifest_dir.join("../../tests/conformance");
    let mut tests = discover_golden_tests(&conformance, 2).unwrap();
    if let Ok(only) = std::env::var("PACO_CONFORMANCE_FILTER") {
        tests.retain(|test| test.path.display().to_string().contains(&only));
    }
    tests.retain(|test| {
        test.build
            && test.kind == TestKind::Run
            && test.signal.is_none()
            // `paco build`, run here as a process for its own `PACO_SANITIZE`, takes no extra objects.
            && test.c_sources.is_empty()
            && !matches!(test.status, GoldenStatus::Skipped { .. })
            && test.platform_skip().is_none()
    });
    let checked: usize = crate::conformance::for_each_case(&tests, check_case).into_iter().sum();
    assert!(checked > 0, "no compiled conformance program was found");
}

/// Builds and runs one case with each backend, and gives how many ran.
fn check_case(test: &GoldenTest) -> usize {
    let legs: &[(&str, &[&str])] =
        if crate::llvm_backend() { &[("cranelift", &[]), ("llvm", &["--release"])] } else { &[("cranelift", &[])] };
    let mut failures = Vec::new();
    let mut checked = 0;
    for &(leg, flags) in legs {
        let work = crate::conformance::work_dir(&test.path, &format!("leak-{leg}"));
        let input = work.join("input.paco");
        let build = Command::new(env!("CARGO_BIN_EXE_paco"))
            .arg("build")
            .args(flags)
            .arg(&input)
            .env("PACO_SANITIZE", "address")
            .output()
            .expect("paco should start");
        if !build.status.success() {
            let stderr = String::from_utf8_lossy(&build.stderr);
            if !crate::llvm_backend() && stderr.contains(crate::conformance::LLVM_MISSING) {
                eprintln!("skipping {} ({leg}): needs the LLVM backend", test.path.display());
                continue;
            }
            if stderr.contains(crate::conformance::LIBRARY_MISSING) {
                eprintln!("skipping {} ({leg}): a linked library is missing on this host", test.path.display());
                continue;
            }
            failures.push(format!("({leg}): build failed: {stderr}"));
            continue;
        }
        let expected = test.expected_run(!flags.is_empty());
        let detect_leaks =
            if expected.exit != 0 || !cfg!(target_os = "linux") { "detect_leaks=0" } else { "detect_leaks=1" };
        let run = paco_driver::output_with_stdin(
            Command::new(input.with_extension(std::env::consts::EXE_EXTENSION))
                .current_dir(&work)
                .envs(&test.env)
                .env("ASAN_OPTIONS", detect_leaks),
            &crate::conformance::stdin_of(&test.path),
        )
        .expect("the program should start");
        let stderr = String::from_utf8_lossy(&run.stderr);
        if run.status.code() != Some(expected.exit) || stderr.contains("Sanitizer") {
            failures.push(format!("({leg}): {}\n{stderr}", run.status));
        } else if paco_test_harness::strip_dir(&String::from_utf8_lossy(&run.stdout), &work) != expected.stdout {
            failures.push(format!("({leg}): stdout differs"));
        }
        checked += 1;
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    checked
}

/// LeakSanitizer runs only on Linux; macOS's AddressSanitizer has no leak
/// detection, so there the check above covers double frees and
/// use-after-free alone.
#[cfg(target_os = "linux")]
#[test]
fn leak_sanitizer_sees_allocations_made_through_the_runtime_allocator() {
    let scratch = crate::scratch::dir("leak-probe");
    if !address_sanitizer_available(&scratch) {
        eprintln!("skipping: the C toolchain has no AddressSanitizer");
        return;
    }
    let input = scratch.join("input.paco");
    fs::write(
        &input,
        "extern \"C\" {\n    fn paco_alloc(size: i64) -> *const i64;\n}\n\nfn main() {\n    unsafe {\n        paco_alloc(64);\n    }\n    print(1)\n}\n",
    )
    .unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg("build")
        .arg(&input)
        .env("PACO_SANITIZE", "address")
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(input.with_extension(std::env::consts::EXE_EXTENSION))
        .env("ASAN_OPTIONS", "detect_leaks=1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(!run.status.success(), "the leak went unreported");
    assert!(stderr.contains("LeakSanitizer") && stderr.contains("64 byte(s) leaked"), "{stderr}");
}

/// LeakSanitizer runs only on Linux; macOS's AddressSanitizer has no leak
/// detection.
#[cfg(target_os = "linux")]
#[test]
fn leak_sanitizer_reports_a_gradient_tape_that_is_never_freed() {
    let scratch = crate::scratch::dir("leak-tape");
    if !address_sanitizer_available(&scratch) {
        eprintln!("skipping: the C toolchain has no AddressSanitizer");
        return;
    }
    let input = scratch.join("input.paco");
    let case =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/autodiff/mutation_accumulator/input.paco");
    fs::copy(case, &input).unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg("build")
        .arg(&input)
        .env("PACO_SANITIZE", "address")
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let binary = input.with_extension(std::env::consts::EXE_EXTENSION);
    let clean = Command::new(&binary).env("ASAN_OPTIONS", "detect_leaks=1").output().unwrap();
    let leaked =
        Command::new(&binary).env("ASAN_OPTIONS", "detect_leaks=1").env("PACO_AD_LEAK_TAPE", "1").output().unwrap();
    assert!(clean.status.success(), "{}", String::from_utf8_lossy(&clean.stderr));
    let stderr = String::from_utf8_lossy(&leaked.stderr);
    assert!(!leaked.status.success() && stderr.contains("LeakSanitizer"), "the leaked tape went unreported: {stderr}");
}
