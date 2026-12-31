//! The stacks tasks run on. Each has the size
//! `PACO_TASK_STACK` sets, followed by a guard page, and never grows or
//! moves: compiled code holds borrows into it.

use std::ffi::OsStr;
use std::sync::OnceLock;

use corosensei::stack::Stack as _;

#[cfg(not(target_os = "linux"))]
pub use corosensei::stack::DefaultStack as Stack;
#[cfg(target_os = "linux")]
pub use linux::Stack;

const DEFAULT_SIZE: usize = 1024 * 1024;
const MIN_SIZE: usize = 64 * 1024;

static SIZE: OnceLock<usize> = OnceLock::new();

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidStackSize;

impl std::fmt::Display for InvalidStackSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "expected a number of bytes >= {MIN_SIZE}")
    }
}

impl std::error::Error for InvalidStackSize {}

fn parse_size(value: &OsStr) -> Result<usize, InvalidStackSize> {
    let size = value.to_str().and_then(|text| text.parse::<usize>().ok());
    // No address space holds `isize::MAX` bytes: creating the stack reports it.
    size.filter(|&size| size >= MIN_SIZE)
        .map(|size| size.min(isize::MAX as usize).next_multiple_of(crate::overflow::page_size()))
        .ok_or(InvalidStackSize)
}

/// Sets the size of every stack this process creates, in bytes, rounded up to
/// the page size. Does nothing once a stack exists.
pub fn set_stack_size(value: &OsStr) -> Result<(), InvalidStackSize> {
    let size = parse_size(value)?;
    let _ = SIZE.set(size);
    Ok(())
}

fn stack_size() -> usize {
    *SIZE.get_or_init(|| DEFAULT_SIZE.next_multiple_of(crate::overflow::page_size()))
}

/// Creates a stack, or ends the process when the system has no memory or no
/// memory mapping left for one.
pub fn new_stack() -> Stack {
    let size = stack_size();
    crate::overflow::reserve_handler_stack();
    Stack::new(size).unwrap_or_else(|error| {
        crate::flush_stdout();
        eprintln!("fatal: could not create a task's stack ({size} bytes): {error}");
        std::process::abort()
    })
}

/// Linux limits how many mappings a process has (65530 by default), and a
/// guard page of another protection than its stack makes two of each stack.
/// Guards installed with `madvise` (Linux 6.13) let the kernel keep all the
/// stacks in one mapping, so only memory limits how many there are.
#[cfg(target_os = "linux")]
mod linux {
    use std::io::{Error, Result};

    use corosensei::stack::valgrind::ValgrindStackRegistration;
    use corosensei::stack::{MIN_STACK_SIZE, StackPointer};

    /// Missing from the `libc` crate.
    const MADV_GUARD_INSTALL: libc::c_int = 102;

    pub struct Stack {
        /// The lowest address, where the guard page is.
        limit: *mut libc::c_void,
        len: usize,
        /// Dropped, like every field, once `drop` has run: it only tells
        /// Valgrind that the range is no longer a stack.
        _valgrind: ValgrindStackRegistration,
    }

    // SAFETY: `Stack` owns its mapping, which any thread may use and unmap.
    unsafe impl Send for Stack {}
    // SAFETY: a shared `Stack` only tells its addresses.
    unsafe impl Sync for Stack {}

    impl Stack {
        /// A stack of at least `size` bytes above a guard page.
        pub fn new(size: usize) -> Result<Self> {
            let page = crate::overflow::page_size();
            let len = size
                .max(MIN_STACK_SIZE)
                .checked_next_multiple_of(page)
                .and_then(|size| size.checked_add(page))
                .ok_or(Error::from(std::io::ErrorKind::OutOfMemory))?;
            // SAFETY: an anonymous mapping where the kernel chooses touches no
            // memory in use, and the guard goes in its lowest page. Dropping
            // `stack` unmaps it when the guard fails.
            unsafe {
                let limit = libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_STACK,
                    -1,
                    0,
                );
                if limit == libc::MAP_FAILED {
                    return Err(Error::last_os_error());
                }
                let stack = Self { limit, len, _valgrind: ValgrindStackRegistration::new(limit.cast(), len) };
                if libc::madvise(limit, page, MADV_GUARD_INSTALL) != 0
                    && libc::mprotect(limit, page, libc::PROT_NONE) != 0
                {
                    return Err(Error::last_os_error());
                }
                Ok(stack)
            }
        }
    }

    impl Drop for Stack {
        fn drop(&mut self) {
            // SAFETY: the range is the mapping `new` made, and nothing runs on
            // a stack being dropped.
            let result = unsafe { libc::munmap(self.limit, self.len) };
            debug_assert_eq!(result, 0, "{}", Error::last_os_error());
        }
    }

    // SAFETY: the mapping is page-aligned, holds at least `MIN_STACK_SIZE`
    // writable bytes and has a guard page at its low end.
    unsafe impl corosensei::stack::Stack for Stack {
        fn base(&self) -> StackPointer {
            StackPointer::new(self.limit as usize + self.len).expect("a mapping does not end at address 0")
        }

        fn limit(&self) -> StackPointer {
            StackPointer::new(self.limit as usize).expect("the kernel maps nothing at address 0")
        }
    }
}

/// Where a task's stack lies.
#[derive(Clone, Copy)]
pub struct StackFrame {
    /// The lowest address, guard page included.
    pub(crate) limit: usize,
    #[cfg_attr(unix, expect(dead_code, reason = "Unix compares the guard page only"))]
    pub(crate) base: usize,
    pub(crate) size: usize,
}

impl StackFrame {
    pub fn new(stack: &Stack) -> Self {
        Self { limit: stack.limit().get(), base: stack.base().get(), size: stack_size() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_size_is_a_number_of_bytes_rounded_up_to_the_page() {
        let page = crate::overflow::page_size();
        let parse = |text: &str| parse_size(OsStr::new(text));
        assert_eq!(parse("65536"), Ok(65536));
        assert_eq!(parse("1000001"), Ok(1_000_001_usize.next_multiple_of(page)));
        for invalid in ["", "abc", "-1", "65535", "1MiB", "99999999999999999999999"] {
            assert_eq!(parse(invalid), Err(InvalidStackSize), "{invalid:?}");
        }
        assert!(parse(&usize::MAX.to_string()).is_ok(), "rounding does not overflow");
    }

    /// `main` is not a worker: it has no `ThreadGuard`, and it creates stacks.
    #[cfg(windows)]
    #[test]
    fn a_stack_has_room_for_the_overflow_handler_whichever_thread_creates_it() {
        let guaranteed = std::thread::spawn(|| new_stack().teb_fields().GuaranteedStackBytes).join().unwrap();
        assert!(guaranteed >= crate::overflow::HANDLER_STACK as usize, "{guaranteed} bytes");
    }
}
