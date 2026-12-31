//! The error-code vocabulary shared by `stdlib::io`, `stdlib::fs`,
//! `stdlib::process` and `stdlib::net`.
//!
//! A fallible operation returns `0` on success or an error code: a positive
//! code is the OS error number, and the negative ones below name conditions
//! the OS does not. `paco_rt_os_error_kind` and `paco_rt_os_error_message`
//! turn a code back into an `io::ErrorKind` index and a message.

use std::io::{self, ErrorKind};

use crate::helpers::{PacoStr, write_str};

pub(crate) const INVALID_PORT: i64 = -1;
pub(crate) const INVALID_UTF8: i64 = -2;
pub(crate) const NEGATIVE_LENGTH: i64 = -3;
pub(crate) const WRITE_ZERO: i64 = -4;
pub(crate) const INVALID_PATH: i64 = -5;
/// A host name that is empty.
pub(crate) const EMPTY_HOST: i64 = -6;
/// A connect port outside 1 to 65535.
pub(crate) const INVALID_CONNECT_PORT: i64 = -7;
/// A host name the system resolver could not turn into an address.
pub(crate) const NAME_NOT_RESOLVED: i64 = -8;
/// A program name, argument or variable with a NUL byte.
pub(crate) const INVALID_ARGUMENT: i64 = -9;
/// An environment variable whose name is empty or has a `=`.
pub(crate) const INVALID_VARIABLE: i64 = -10;
/// Text for the stdin of a program that replaces the process writing it.
pub(crate) const STDIN_WITH_REPLACE: i64 = -11;
/// An address to listen on that is not an IP literal.
pub(crate) const INVALID_ADDRESS: i64 = -12;
/// Something done on a listener or a stream after `close`.
pub(crate) const CLOSED: i64 = -13;
/// `start_tls` on a stream that has TLS, or unread bytes.
pub(crate) const TLS_STARTED: i64 = -14;
/// The file `SSL_CERT_FILE` names has no certificate that can be read.
pub(crate) const TLS_ROOTS: i64 = -15;
/// A name no certificate can be for.
pub(crate) const TLS_NAME: i64 = -16;
pub(crate) const TLS_EXPIRED: i64 = -17;
pub(crate) const TLS_NOT_YET_VALID: i64 = -18;
pub(crate) const TLS_WRONG_NAME: i64 = -19;
pub(crate) const TLS_UNKNOWN_ISSUER: i64 = -20;
pub(crate) const TLS_BAD_CERTIFICATE: i64 = -21;
/// The server has no TLS version or cipher in common.
pub(crate) const TLS_INCOMPATIBLE: i64 = -22;
/// The server ended the connection with an alert.
pub(crate) const TLS_REFUSED: i64 = -23;
/// Bytes that aren't TLS, such as a plain HTTP answer.
pub(crate) const TLS_NOT_TLS: i64 = -24;
pub(crate) const TLS_FAILED: i64 = -25;
/// The task was cancelled; it is unwinding, so the program never sees this.
pub(crate) const CANCELLED: i64 = -26;
/// An error with no OS error number is `KIND_BASE - kind_index(kind)`.
const KIND_BASE: i64 = -100;

/// `stdlib::io::ErrorKind`'s variants, in order. Keep the two in step.
const KINDS: [ErrorKind; 18] = [
    ErrorKind::NotFound,
    ErrorKind::PermissionDenied,
    ErrorKind::AlreadyExists,
    ErrorKind::IsADirectory,
    ErrorKind::NotADirectory,
    ErrorKind::DirectoryNotEmpty,
    ErrorKind::AddrInUse,
    ErrorKind::AddrNotAvailable,
    ErrorKind::ConnectionRefused,
    ErrorKind::ConnectionReset,
    ErrorKind::ConnectionAborted,
    ErrorKind::NotConnected,
    ErrorKind::BrokenPipe,
    ErrorKind::TimedOut,
    ErrorKind::InvalidInput,
    ErrorKind::InvalidData,
    ErrorKind::UnexpectedEof,
    ErrorKind::Other,
];

fn kind_index(kind: ErrorKind) -> i64 {
    KINDS.iter().position(|known| *known == kind).unwrap_or(KINDS.len() - 1) as i64
}

pub(crate) fn code_of(error: &io::Error) -> i64 {
    error.raw_os_error().map_or_else(|| KIND_BASE - kind_index(error.kind()), i64::from)
}

/// The index of the code's kind in `stdlib::io::ErrorKind`.
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_os_error_kind(code: i64) -> i64 {
    match code {
        INVALID_PORT | NEGATIVE_LENGTH | INVALID_PATH | EMPTY_HOST | INVALID_CONNECT_PORT | INVALID_ARGUMENT
        | INVALID_VARIABLE | STDIN_WITH_REPLACE | INVALID_ADDRESS | TLS_STARTED | TLS_ROOTS | TLS_NAME => {
            kind_index(ErrorKind::InvalidInput)
        }
        NAME_NOT_RESOLVED => kind_index(ErrorKind::NotFound),
        INVALID_UTF8 | TLS_FAILED..=TLS_EXPIRED => kind_index(ErrorKind::InvalidData),
        CLOSED => kind_index(ErrorKind::NotConnected),
        WRITE_ZERO => kind_index(ErrorKind::Other),
        _ if code <= KIND_BASE => (KIND_BASE - code).min(KINDS.len() as i64 - 1),
        _ => i32::try_from(code)
            .map_or(kind_index(ErrorKind::Other), |os| kind_index(io::Error::from_raw_os_error(os).kind())),
    }
}

/// The code's message, such as `No such file or directory (os error 2)`.
///
/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_os_error_message(code: i64, out: *mut PacoStr) {
    let message = match code {
        INVALID_PORT => "the port is not between 0 and 65535".to_string(),
        INVALID_UTF8 => "the data is not valid UTF-8".to_string(),
        NEGATIVE_LENGTH => "the read length is negative".to_string(),
        WRITE_ZERO => "the connection took no more data".to_string(),
        INVALID_PATH => "the path is not valid".to_string(),
        EMPTY_HOST => "the host is empty".to_string(),
        INVALID_CONNECT_PORT => "the port is not between 1 and 65535".to_string(),
        NAME_NOT_RESOLVED => "the host name could not be resolved".to_string(),
        INVALID_ARGUMENT => "a program name, argument or variable has a NUL byte".to_string(),
        INVALID_VARIABLE => "the name of an environment variable is empty or has `=`".to_string(),
        STDIN_WITH_REPLACE => "a program that replaces this one can't be given text for stdin".to_string(),
        INVALID_ADDRESS => "the address is not an IP address".to_string(),
        CLOSED => "it was closed by this program".to_string(),
        TLS_STARTED => "TLS has to start once, before anything is read as text".to_string(),
        TLS_ROOTS => "the file SSL_CERT_FILE names has no certificate that can be read".to_string(),
        TLS_NAME => "the host is not a name or an address a certificate can be for".to_string(),
        TLS_EXPIRED => "the server's certificate has expired".to_string(),
        TLS_NOT_YET_VALID => "the server's certificate is not valid yet".to_string(),
        TLS_WRONG_NAME => "the server's certificate is for another name".to_string(),
        TLS_UNKNOWN_ISSUER => "the server's certificate comes from an unknown issuer".to_string(),
        TLS_BAD_CERTIFICATE => "the server's certificate is not valid".to_string(),
        TLS_INCOMPATIBLE => "the server supports no TLS version or cipher this program does".to_string(),
        TLS_REFUSED => "the server refused the TLS connection".to_string(),
        TLS_NOT_TLS => "the server did not answer with TLS".to_string(),
        TLS_FAILED => "the TLS connection failed".to_string(),
        _ if code <= KIND_BASE => format!("{:?}", KINDS[paco_rt_os_error_kind(code) as usize]),
        _ => i32::try_from(code)
            .map_or_else(|_| format!("error {code}"), |os| io::Error::from_raw_os_error(os).to_string()),
    };
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, message.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_negative_codes_map_to_their_kinds() {
        assert_eq!(paco_rt_os_error_kind(INVALID_PATH), kind_index(ErrorKind::InvalidInput));
        assert_eq!(paco_rt_os_error_kind(INVALID_UTF8), kind_index(ErrorKind::InvalidData));
        assert_eq!(paco_rt_os_error_kind(INVALID_PORT), kind_index(ErrorKind::InvalidInput));
        assert_eq!(paco_rt_os_error_kind(EMPTY_HOST), kind_index(ErrorKind::InvalidInput));
        assert_eq!(paco_rt_os_error_kind(INVALID_CONNECT_PORT), kind_index(ErrorKind::InvalidInput));
        for code in [INVALID_ARGUMENT, INVALID_VARIABLE, STDIN_WITH_REPLACE] {
            assert_eq!(paco_rt_os_error_kind(code), kind_index(ErrorKind::InvalidInput));
        }
        for code in [INVALID_ADDRESS, TLS_STARTED, TLS_ROOTS, TLS_NAME] {
            assert_eq!(paco_rt_os_error_kind(code), kind_index(ErrorKind::InvalidInput));
        }
        for code in TLS_FAILED..=TLS_EXPIRED {
            assert_eq!(paco_rt_os_error_kind(code), kind_index(ErrorKind::InvalidData));
        }
        assert_eq!(paco_rt_os_error_kind(CLOSED), kind_index(ErrorKind::NotConnected));
        assert_eq!(paco_rt_os_error_kind(NAME_NOT_RESOLVED), kind_index(ErrorKind::NotFound));
        assert_eq!(paco_rt_os_error_kind(WRITE_ZERO), kind_index(ErrorKind::Other));
    }

    #[test]
    fn every_kind_index_is_in_the_kinds_table() {
        for index in 0..KINDS.len() as i64 {
            assert_eq!(paco_rt_os_error_kind(KIND_BASE - index), index);
        }
        assert_eq!(paco_rt_os_error_kind(KIND_BASE - KINDS.len() as i64), KINDS.len() as i64 - 1);
    }
}
