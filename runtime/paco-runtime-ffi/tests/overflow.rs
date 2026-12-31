//! A stack overflow ends the whole process, as does a bad `PACO_TASK_STACK`,
//! so each test re-execs its own test binary as a child (see `exit.rs`) and
//! checks from the outside how it ended.

use std::hint::black_box;
use std::process::{Command, Output};

use paco_runtime_ffi::{paco_rt_init, paco_rt_join, paco_rt_spawn};

const CHILD: &str = "PACO_OVERFLOW_CHILD";

fn is_child() -> bool {
    std::env::var_os(CHILD).is_some()
}

fn run_child(test: &str, stack: Option<&str>) -> Output {
    let mut command = Command::new(std::env::current_exe().expect("the test binary has a path"));
    command.args(["--exact", test, "--nocapture", "--test-threads=1"]).env(CHILD, "1").env_remove("PACO_TASK_STACK");
    if let Some(stack) = stack {
        command.env("PACO_TASK_STACK", stack);
    }
    command.output().expect("the test binary runs again as a child")
}

/// Uses at least `depth` times 1 KiB of stack.
fn recurse(depth: usize) -> usize {
    let frame = black_box([depth; 128]);
    if depth == 0 { 0 } else { recurse(depth - 1) + usize::from(black_box(&frame)[0] == depth) }
}

unsafe extern "C-unwind" fn overflows(_captures: *const u8, _result: *mut u8) {
    black_box(recurse(usize::MAX));
}

unsafe extern "C-unwind" fn uses_4_mib(_captures: *const u8, _result: *mut u8) {
    assert_eq!(recurse(4096), 4096);
}

type Thunk = unsafe extern "C-unwind" fn(*const u8, *mut u8);

/// Runs `thunk` in a task and returns what `paco_rt_join` does.
fn run_task(thunk: Thunk) -> i32 {
    // SAFETY: the thunks above read no captures and write no result.
    unsafe {
        let handle = paco_rt_spawn(thunk, std::ptr::null(), 0, 0);
        paco_rt_join(handle, std::ptr::null_mut(), 0, std::ptr::null_mut())
    }
}

#[track_caller]
fn assert_overflow(output: &Output, size: usize) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = format!("fatal: stack overflow in a task (stack size {size} bytes); raise it with PACO_TASK_STACK\n");
    assert!(stderr.contains(&message), "{:?}: {stderr}", output.status);
    #[cfg(unix)]
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&output.status), Some(libc::SIGABRT));
    #[cfg(windows)]
    assert_eq!(output.status.code(), Some(0xC000_00FD_u32 as i32));
}

#[test]
fn a_task_that_overflows_its_stack_is_reported() {
    if is_child() {
        paco_rt_init();
        run_task(overflows);
        return;
    }
    let test = "a_task_that_overflows_its_stack_is_reported";
    assert_overflow(&run_child(test, None), 1024 * 1024);
    assert_overflow(&run_child(test, Some("262144")), 256 * 1024);
}

#[test]
fn a_larger_stack_makes_room_for_a_deeper_task() {
    if is_child() {
        paco_rt_init();
        assert_eq!(run_task(uses_4_mib), 0);
        return;
    }
    let test = "a_larger_stack_makes_room_for_a_deeper_task";
    assert_overflow(&run_child(test, None), 1024 * 1024);
    let output = run_child(test, Some("67108864"));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn an_invalid_stack_size_ends_the_process_with_status_2() {
    if is_child() {
        paco_rt_init();
        return;
    }
    for invalid in ["abc", "65535", ""] {
        let output = run_child("an_invalid_stack_size_ends_the_process_with_status_2", Some(invalid));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{invalid:?}: {stderr}");
        assert!(stderr.contains("PACO_TASK_STACK: expected a number of bytes >= 65536\n"), "{stderr}");
    }
}

/// The handler must leave every other fault to whatever handled it before.
#[test]
#[cfg(unix)]
fn a_fault_that_is_not_an_overflow_still_ends_the_process_with_its_signal() {
    unsafe extern "C-unwind" fn faults(_captures: *const u8, _result: *mut u8) {
        // SAFETY: not sound, on purpose: the page is unmapped, so this faults.
        unsafe { black_box(std::ptr::with_exposed_provenance::<u8>(4096).read_volatile()) };
    }
    if is_child() {
        paco_rt_init();
        run_task(faults);
        return;
    }
    let output = run_child("a_fault_that_is_not_an_overflow_still_ends_the_process_with_its_signal", None);
    let signal = std::os::unix::process::ExitStatusExt::signal(&output.status);
    assert!(matches!(signal, Some(libc::SIGSEGV | libc::SIGBUS)), "{:?}", output.status);
    assert!(!String::from_utf8_lossy(&output.stderr).contains("stack overflow"));
}
