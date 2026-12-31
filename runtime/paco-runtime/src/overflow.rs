//! Reports a stack overflow in a task, which would otherwise
//! end the process with a bare signal, and ends the process.

use std::cell::Cell;
use std::io::Write;

use crate::locals::Locals;
use crate::stack::StackFrame;

thread_local! {
    /// The locals of a thread with a [`ThreadGuard`], null on any other. It has
    /// no destructor and no lazy initialization, so the handler may read it.
    static LOCALS: Cell<*const Locals> = const { Cell::new(std::ptr::null()) };
}

/// Lets the thread that created it report an overflow of the tasks it runs,
/// until dropped.
pub struct ThreadGuard {
    _platform: platform::ThreadGuard,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl ThreadGuard {
    #[must_use = "dropping the guard ends the reporting"]
    pub fn install() -> Self {
        LOCALS.with(|cell| cell.set(crate::locals::address()));
        Self { _platform: platform::ThreadGuard::install(), _not_send: std::marker::PhantomData }
    }
}

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        LOCALS.with(|cell| cell.set(std::ptr::null()));
    }
}

/// The stack of the task this thread is running, if it `matches`. Safe to
/// call from a signal handler.
fn running_stack(matches: impl Fn(&StackFrame) -> bool) -> Option<StackFrame> {
    let locals = LOCALS.with(Cell::get);
    if locals.is_null() {
        return None;
    }
    // SAFETY: a non-null `LOCALS` points to this thread's own locals, alive
    // until the thread ends, after its guard is dropped. The code this
    // interrupted may have them mutably borrowed, so only the field is read,
    // through a raw pointer; it is a single word, written whole.
    let stack = unsafe { std::ptr::read_volatile(&raw const (*locals).stack) };
    // SAFETY: a non-null `stack` is in the `TaskEntry` the worker holds.
    unsafe { stack.as_ref() }.copied().filter(matches)
}

/// The message, built without allocating: the thread that overflowed may hold
/// the allocator's lock.
fn with_message(size: usize, write: impl FnOnce(&[u8])) {
    let mut buffer = [0u8; 128];
    let mut rest = &mut buffer[..];
    let _ = writeln!(rest, "fatal: stack overflow in a task (stack size {size} bytes); raise it with PACO_TASK_STACK");
    let unused = rest.len();
    write(&buffer[..buffer.len() - unused]);
}

#[cfg(all(test, windows))]
pub(crate) use platform::HANDLER_STACK;
pub(crate) use platform::{page_size, reserve_handler_stack};

#[cfg(unix)]
mod platform {
    use std::sync::OnceLock;

    use corosensei::stack::{DefaultStack, Stack};

    const SIGNALS: [libc::c_int; 2] = [libc::SIGSEGV, libc::SIGBUS];
    /// What each of `SIGNALS` did before.
    static PREVIOUS: [OnceLock<libc::sigaction>; 2] = [OnceLock::new(), OnceLock::new()];

    pub(crate) fn page_size() -> usize {
        // SAFETY: `sysconf` only reads its argument.
        unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
    }

    /// The handler has a stack of its own, so a task's needs no room for it.
    pub(crate) fn reserve_handler_stack() {}

    /// The stack the handler runs on, since the thread's own has no room left.
    pub(super) struct ThreadGuard(Option<DefaultStack>);

    impl ThreadGuard {
        pub(super) fn install() -> Self {
            static HANDLER: std::sync::Once = std::sync::Once::new();
            HANDLER.call_once(install_handler);

            // SAFETY: a zeroed `stack_t` is a valid out-parameter, and a null
            // first argument only queries.
            let current = unsafe {
                let mut current: libc::stack_t = std::mem::zeroed();
                libc::sigaltstack(std::ptr::null(), &mut current);
                current
            };
            // AddressSanitizer gives each thread one, and frees it itself.
            if current.ss_flags & libc::SS_DISABLE == 0 {
                return Self(None);
            }
            let size = handler_stack_size();
            let Ok(stack) = DefaultStack::new(size) else { return Self(None) };
            let ours =
                libc::stack_t { ss_sp: (stack.base().get() - size) as *mut libc::c_void, ss_flags: 0, ss_size: size };
            // SAFETY: `ours` is the writable part of `stack`, above its guard
            // page, which nothing else uses and which outlives its use: `drop`
            // disables it before `stack` is unmapped.
            unsafe { libc::sigaltstack(&ours, std::ptr::null_mut()) };
            Self(Some(stack))
        }
    }

    impl Drop for ThreadGuard {
        fn drop(&mut self) {
            if self.0.is_some() {
                let none =
                    libc::stack_t { ss_sp: std::ptr::null_mut(), ss_flags: libc::SS_DISABLE, ss_size: libc::SIGSTKSZ };
                // SAFETY: disabling the alternate stack needs only `ss_flags`
                // (macOS checks the size too); no handler runs on it now.
                unsafe { libc::sigaltstack(&none, std::ptr::null_mut()) };
            }
        }
    }

    /// Room for the handler and for the registers the kernel saves, whose size
    /// depends on the processor.
    fn handler_stack_size() -> usize {
        const HANDLER: usize = 64 * 1024;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: `getauxval` only reads its argument, and answers 0 for an unknown one.
        let registers = unsafe { libc::getauxval(libc::AT_MINSIGSTKSZ) as usize };
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let registers = 0;
        (HANDLER + registers).next_multiple_of(page_size())
    }

    fn install_handler() {
        for (signal, previous) in SIGNALS.into_iter().zip(&PREVIOUS) {
            // SAFETY: a zeroed `sigaction` is a valid one, filled in below with
            // a handler of the type `SA_SIGINFO` asks for; `signal` is valid.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_fault as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, &action, &mut old) == 0 {
                    let _ = previous.set(old);
                }
            }
        }
    }

    /// Only calls functions that are safe in a signal handler.
    unsafe extern "C" fn on_fault(signal: libc::c_int, info: *mut libc::siginfo_t, _context: *mut libc::c_void) {
        // SAFETY: the kernel passes a valid `siginfo_t`, which for these
        // signals holds the address of the fault.
        let address = unsafe { (*info).si_addr() } as usize;
        let page = page_size();
        if let Some(stack) = super::running_stack(|stack| (stack.limit..stack.limit + page).contains(&address)) {
            super::with_message(stack.size, |message| {
                // SAFETY: `message` is a live byte slice.
                unsafe { libc::write(libc::STDERR_FILENO, message.as_ptr().cast(), message.len()) };
            });
            // SAFETY: `abort` has no preconditions.
            unsafe { libc::abort() };
        }
        // Another fault: the instruction runs again on return, and does what it did before this handler.
        let index = SIGNALS.iter().position(|&known| known == signal).unwrap_or(0);
        // SAFETY: a zeroed `sigaction` is the default action, and a stored one
        // came from the kernel.
        unsafe {
            let default: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, PREVIOUS[index].get().unwrap_or(&default), std::ptr::null_mut());
        }
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::Foundation::EXCEPTION_STACK_OVERFLOW;
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    use windows_sys::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS};
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetThreadStackGuarantee, TerminateProcess};

    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    /// What the handler may use of the stack that overflowed. One page, what a
    /// stack has by default, is not enough on every processor: the system saves
    /// the registers there before it calls the handler.
    pub(crate) const HANDLER_STACK: u32 = 0x5000;

    pub(crate) fn page_size() -> usize {
        // SAFETY: a zeroed `SYSTEM_INFO` is a valid out-parameter.
        unsafe {
            let mut info: SYSTEM_INFO = std::mem::zeroed();
            GetSystemInfo(&mut info);
            info.dwPageSize as usize
        }
    }

    /// Has the stacks this thread creates from now on keep `HANDLER_STACK`
    /// bytes for the handler: corosensei gives each one the guarantee of the
    /// thread that creates it, which need not be the one that runs it.
    pub(crate) fn reserve_handler_stack() {
        let mut size = HANDLER_STACK;
        // SAFETY: `size` is a valid in-out parameter.
        unsafe { SetThreadStackGuarantee(&mut size) };
    }

    pub(super) struct ThreadGuard;

    impl ThreadGuard {
        pub(super) fn install() -> Self {
            static HANDLER: std::sync::Once = std::sync::Once::new();
            HANDLER.call_once(|| {
                // SAFETY: `on_exception` has the signature the system calls,
                // and is never unloaded.
                unsafe { AddVectoredExceptionHandler(0, Some(on_exception)) };
            });
            Self
        }
    }

    unsafe extern "system" fn on_exception(exception: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes valid pointers to the exception's record.
        let code = unsafe { (*(*exception).ExceptionRecord).ExceptionCode };
        if code != EXCEPTION_STACK_OVERFLOW {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // It runs on the stack that overflowed.
        let here = std::ptr::from_ref(&code) as usize;
        let Some(stack) = super::running_stack(|stack| (stack.limit..stack.base).contains(&here)) else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        super::with_message(stack.size, |message| {
            let mut written = 0;
            // SAFETY: `message` is a live byte slice and `written` a valid out-parameter.
            unsafe {
                WriteFile(
                    GetStdHandle(STD_ERROR_HANDLE),
                    message.as_ptr(),
                    message.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
        });
        // SAFETY: the pseudo-handle of the current process is always valid.
        unsafe { TerminateProcess(GetCurrentProcess(), EXCEPTION_STACK_OVERFLOW as u32) };
        EXCEPTION_CONTINUE_SEARCH
    }
}
