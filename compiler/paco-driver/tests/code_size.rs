use object::{BinaryFormat, Object, ObjectSection, ObjectSymbol, SectionKind};

use crate::scratch::write_temp_paco;

/// Builds `input` with `flags` and hands the binary to `read`.
fn inspect<T>(input: &std::path::Path, flags: &[&str], read: impl FnOnce(&object::File) -> T) -> T {
    let build = std::process::Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg("build")
        .args(flags)
        .arg(input)
        .output()
        .expect("paco binary should run");
    assert!(build.status.success(), "{flags:?}: {}", String::from_utf8_lossy(&build.stderr));
    let data = std::fs::read(input.with_extension(std::env::consts::EXE_EXTENSION)).expect("the build left a binary");
    read(&object::File::parse(&*data).expect("the binary should parse"))
}

/// The bytes of code in a program whose `many` has `lines` lines that can each
/// exit, each with one more string to drop than the line before.
fn code_size(lines: usize, flags: &[&str]) -> u64 {
    let body: String = (0..lines).map(|index| format!("    let x{index} = step(n)?;\n")).collect();
    let source = format!(
        "fn step(n: i64) -> Result<string, string> {{\n    if n < 0 {{ return Err(\"negative\"); }}\n    Ok(\"step\")\n}}\n\n\
         fn many(n: i64) -> Result<string, string> {{\n{body}    Ok(x0)\n}}\n\n\
         fn main() {{\n    match many(1) {{\n        Ok(text) => print(text),\n        Err(e) => print(e),\n    }}\n}}\n"
    );
    let input = write_temp_paco("code-size", &source);
    inspect(&input, flags, |binary| {
        binary.sections().filter(|section| section.kind() == SectionKind::Text).map(|section| section.size()).sum()
    })
}

/// Going from 80 to 160 lines adds twice the code that going from 40 to 80
/// does. It would add four times as much if each exit repeated its drops.
#[test]
fn code_grows_in_proportion_to_the_lines_that_can_exit() {
    for &backend in crate::backends() {
        for flags in [&["--backend", backend][..], &["--release", "--backend", backend]] {
            let [short, middle, long] = [40, 80, 160].map(|lines| code_size(lines, flags));
            let (first, second) = (middle - short, long - middle);
            assert!(second < first * 3, "{flags:?}: 40 more lines add {first} bytes, the next 80 add {second}");
        }
    }
}

/// Where a panic happened is data, so moving a function to other lines leaves
/// its code as it was (#457).
#[test]
fn a_line_added_above_a_function_changes_no_code() {
    let source = "fn pick(xs: &Vec<i64>, at: i64) -> i64 {\n    xs[0] / (at - 5) + at\n}\n\n\
                  fn main() {\n    let mut xs = Vec::new();\n    xs.push(1);\n    xs.push(2);\n    xs.push(3);\n    let pick_at = || pick(&xs, 5);\n    print(pick_at());\n    panic(\"end\");\n}\n";
    for &backend in crate::backends() {
        for flags in [&["--backend", backend][..], &["--release", "--backend", backend]] {
            let input = write_temp_paco("moved-lines", source);
            let build = || {
                let code = inspect(&input, flags, |binary| {
                    let code = binary.sections().filter(|section| section.kind() == SectionKind::Text);
                    code.map(|section| section.data().expect("code has bytes").to_vec()).collect::<Vec<_>>()
                });
                let run = std::process::Command::new(input.with_extension(std::env::consts::EXE_EXTENSION)).output();
                (code, String::from_utf8_lossy(&run.expect("the program should start").stderr).into_owned())
            };
            let (code, panic) = build();
            assert!(panic.contains(".paco:2:5: division by zero"), "{flags:?}: {panic}");
            std::fs::write(&*input, format!("// one\n// two\n{source}")).expect("the source should be writable");
            let (moved, panic) = build();
            assert!(panic.contains(".paco:4:5: division by zero"), "{flags:?}: {panic}");
            assert!(code == moved, "{flags:?}: the code changed");
        }
    }
}

const PANICS_IN_COUNTDOWN: &str = "fn countdown(n: i64) -> i64 {\n    if n == 0 {\n        panic(\"liftoff\")\n    }\n    countdown(n - 1) + n\n}\n\n\
     fn main() {\n    print(countdown(3));\n}\n";

fn has_debug_info(binary: &object::File) -> bool {
    binary.section_by_name(".debug_info").is_some()
}

fn names_countdown(binary: &object::File) -> bool {
    binary.symbols().any(|symbol| symbol.name().is_ok_and(|name| name.contains("countdown")))
}

/// What the program built from `input` writes to stderr when it panics.
fn panic_text(input: &std::path::Path) -> String {
    let run = std::process::Command::new(input.with_extension(std::env::consts::EXE_EXTENSION)).output();
    let run = run.expect("the program should start");
    assert_eq!(run.status.code(), Some(101));
    String::from_utf8_lossy(&run.stderr).into_owned()
}

/// A release binary has no names unless `--symbols` keeps the symbol table,
/// and its panics read the same either way (#437).
#[test]
fn a_release_binary_keeps_names_only_with_symbols() {
    for &backend in crate::backends() {
        let input = write_temp_paco("symbols", PANICS_IN_COUNTDOWN);
        let release = ["--release", "--backend", backend];
        // PE keeps the names in a separate file and Mach-O a table of the exported ones.
        let (elf, countdown) = inspect(&input, &release, |binary| {
            assert!(!has_debug_info(binary), "{backend}");
            (binary.format() == BinaryFormat::Elf, names_countdown(binary))
        });
        assert!(!(elf && countdown), "{backend}: a release build should drop the symbol table");
        let panic = panic_text(&input);
        assert!(panic.ends_with(".paco:3:9: liftoff\n"), "{backend}: {panic}");

        inspect(&input, &["--release", "--backend", backend, "--symbols"], |binary| {
            assert!(!has_debug_info(binary), "{backend}");
            assert!(names_countdown(binary) || binary.format() == BinaryFormat::Pe, "{backend}");
        });
        assert_eq!(panic_text(&input), panic, "{backend}");
    }
}

#[test]
fn a_debug_build_still_prints_a_trace() {
    let input = write_temp_paco("debug-trace", PANICS_IN_COUNTDOWN);
    inspect(&input, &[], |_| ());
    let panic = panic_text(&input);
    assert!(panic.contains("   at countdown ("), "{panic}");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[cfg_attr(not(feature = "llvm"), ignore = "needs the LLVM backend (the `llvm` feature)")]
fn a_one_line_release_program_is_at_most_a_megabyte() {
    let input = write_temp_paco("one-line", "fn main() {\n    print(\"hello\")\n}\n");
    inspect(&input, &["--release"], |_| ());
    let size = std::fs::metadata(input.with_extension("")).expect("the build left a binary").len();
    assert!(size <= 1_000_000, "{size} bytes");
}

#[test]
fn symbols_without_release_is_a_usage_error() {
    let input = write_temp_paco("symbols-debug", "fn main() {}\n");
    let build = std::process::Command::new(env!("CARGO_BIN_EXE_paco"))
        .args(["build", "--symbols"])
        .arg(&input)
        .output()
        .expect("paco binary should run");
    assert_eq!(build.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&build.stderr).contains("--release"));
}

/// The TLS library is about a megabyte or more, by architecture: only a program that calls
/// `start_tls` has it.
#[cfg(target_os = "linux")]
#[test]
fn a_program_that_uses_no_tls_links_no_cryptography() {
    let source = |tls: &str| {
        format!(
            "use stdlib::net;\n\nfn main() {{\n    let stream = net::connect(&\"127.0.0.1\", 1).unwrap();\n    \
             {tls}stream.write_string(&\"hello\").unwrap();\n}}\n"
        )
    };
    let plain = write_temp_paco("no-tls", &source(""));
    let encrypted = write_temp_paco("tls", &source("stream.start_tls(&\"localhost\").unwrap();\n    "));
    for &backend in crate::backends() {
        for flags in [&["--backend", backend][..], &["--release", "--backend", backend]] {
            let size = |binary: &object::File| -> u64 {
                let loaded = |kind| matches!(kind, SectionKind::Text | SectionKind::ReadOnlyData);
                binary.sections().filter(|section| loaded(section.kind())).map(|section| section.size()).sum()
            };
            let [plain, encrypted] = [&plain, &encrypted].map(|input| inspect(input, flags, size));
            assert!(plain + 500_000 < encrypted, "{flags:?}: {plain} bytes without TLS, {encrypted} with it");
        }
    }
}
