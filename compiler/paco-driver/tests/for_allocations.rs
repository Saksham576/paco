//! What a program allocates while it walks a collection (spec §3, "Iterating
//! with `for`") or calls a method on it (spec §13, "The prelude"). Each binary
//! runs with a `malloc` that counts its calls, once per number of rounds; the
//! building of the `Vec` is the same in all of them.

use std::path::Path;
use std::process::Command;

const COUNTING_MALLOC: &str = r#"
#include <stddef.h>
#include <stdio.h>
extern void *__libc_malloc(size_t);
extern void *__libc_calloc(size_t, size_t);
extern void *__libc_realloc(void *, size_t);
static unsigned long calls;
static void count(void) { __atomic_add_fetch(&calls, 1, __ATOMIC_RELAXED); }
void *malloc(size_t size) { count(); return __libc_malloc(size); }
void *calloc(size_t n, size_t size) { count(); return __libc_calloc(n, size); }
void *realloc(void *old, size_t size) { count(); return __libc_realloc(old, size); }
__attribute__((destructor)) static void report(void) { dprintf(2, "%lu\n", calls); }
"#;

/// Calls `check` for each backend with a function that runs `source` with one
/// argument and gives the number of allocations it made.
fn on_each_backend(name: &str, source: &str, check: impl Fn(&str, &dyn Fn(&str) -> u64)) {
    if !cfg!(all(target_os = "linux", target_env = "gnu")) {
        eprintln!("skipping: the counting allocator wraps glibc's");
        return;
    }
    let work = crate::scratch::dir(name);
    let wrapper = work.join("count.c");
    let library = work.join("count.so");
    std::fs::write(&wrapper, COUNTING_MALLOC).expect("the allocator source should be writable");
    let compiled = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(&library).arg(&wrapper).status();
    assert!(compiled.is_ok_and(|status| status.success()), "the counting allocator should build");

    let legs: &[(&str, &[&str])] =
        if crate::llvm_backend() { &[("cranelift", &[]), ("llvm", &["--release"])] } else { &[("cranelift", &[])] };
    for &(leg, flags) in legs {
        let input = work.join(format!("{leg}.paco"));
        std::fs::write(&input, source).expect("the test source should be writable");
        let build = Command::new(env!("CARGO_BIN_EXE_paco"))
            .args(["build", "--link", "dynamic"])
            .args(flags)
            .arg(&input)
            .env("PACO_SYSTEM_ALLOC", "1")
            .output()
            .expect("paco should start");
        assert!(build.status.success(), "{leg}: {}", String::from_utf8_lossy(&build.stderr));
        check(leg, &|rounds| {
            let run = Command::new(input.with_extension(""))
                .arg(rounds)
                .env("LD_PRELOAD", &library)
                .output()
                .expect("the program should start");
            assert!(run.status.success(), "{leg}: {}", String::from_utf8_lossy(&run.stderr));
            String::from_utf8_lossy(&run.stderr).trim().parse().expect("the allocation count")
        });
    }
}

#[test]
fn a_for_over_a_borrowed_vec_allocates_nothing() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/bench/for_over_vec.paco");
    let source = std::fs::read_to_string(source).unwrap();
    on_each_backend("for-allocations", &source, |leg, allocations| {
        let once = allocations("1");
        assert!(once >= 100_000, "{leg}: building the strings allocates, so the counter should see it: {once}");
        assert_eq!(allocations("5"), once, "{leg}: four more walks of 100 000 strings allocated");
    });
}

/// `BODY` runs once per round on a `Vec<string>` of 100 elements.
const ROUNDS: &str = r#"
use stdlib::env;
use stdlib::string;

fn main() {
    let args = env::args();
    let rounds = args[args.len() - 1].parse_int().unwrap_or(1);
    let mut v: Vec<string> = Vec::new();
    for i in 0..100 {
        v.push(i.to_string());
    }
    let sep = ", ";
    let mut total: i64 = 0;
    for _ in 0..rounds {
        BODY
    }
    print(total);
}
"#;

/// The allocations of 1000 more rounds. A short program can end before every
/// runtime thread has started, so the total varies by a few between runs.
fn assert_allocations_per_round(name: &str, body: &str, expected: u64) {
    on_each_backend(name, &ROUNDS.replace("BODY", body), |leg, allocations| {
        let more = allocations("1001").saturating_sub(allocations("1"));
        assert!(more.abs_diff(1000 * expected) < 100, "{leg}: 1000 rounds of `{body}` allocated {more} times");
    });
}

#[test]
fn reverse_and_swap_allocate_nothing() {
    assert_allocations_per_round("in-place", "v.reverse(); v.swap(0, 99); total = total + v[0].len();", 0);
}

#[test]
fn join_allocates_once() {
    assert_allocations_per_round("join", "total = total + v.join(&sep).len();", 1);
}

#[test]
fn iterator_adaptors_allocate_nothing() {
    assert_allocations_per_round(
        "adaptors",
        "let limit = 1;
        let chain = v.iter().filter(|s| s.len() > limit).enumerate().skip(1).take(50).map(|(i, s)| i + s.len());
        total = total + chain.zip(v.iter().rev()).fold(0, |sum, (n, s)| sum + n + s.len());",
        0,
    );
}

/// An empty buffer, which then grows with the items: 4, 8, 16, .. 128.
#[test]
fn collect_allocates_only_its_buffer() {
    assert_allocations_per_round("collect", "total = total + v.iter().collect<Vec<&string>>().len();", 7);
}

/// 1 MiB of fields, split and trimmed: every piece is a view.
#[test]
fn splitting_and_trimming_a_csv_allocates_nothing() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/bench/split_csv.paco");
    let source = std::fs::read_to_string(source).unwrap();
    on_each_backend("split-allocations", &source, |leg, allocations| {
        let more = allocations("5").saturating_sub(allocations("1"));
        assert!(more < 100, "{leg}: four more passes over 1 MiB of fields allocated {more} times");
    });
}

#[test]
fn parts_of_a_string_allocate_nothing() {
    assert_allocations_per_round(
        "string-views",
        "let text = v[42].trim();
        let half = text.get(0..1).unwrap();
        let first = text.split(half).next().unwrap();
        total = total + first.len() + text.lines().count() + text.as_bytes().len();",
        0,
    );
}
