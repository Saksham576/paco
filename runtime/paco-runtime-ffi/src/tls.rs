//! TLS for `Stream::start_tls`: rustls over a stream's socket. The session
//! only turns bytes into other bytes, so its lock is held while one
//! non-blocking read or write moves them, never while a task waits.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{CertificateError, ClientConfig, ClientConnection, Error, RootCertStore};

use crate::net::{Interest, StreamOpaque};
use crate::os_error::{
    TLS_BAD_CERTIFICATE, TLS_EXPIRED, TLS_FAILED, TLS_INCOMPATIBLE, TLS_NAME, TLS_NOT_TLS, TLS_NOT_YET_VALID,
    TLS_REFUSED, TLS_ROOTS, TLS_UNKNOWN_ISSUER, TLS_WRONG_NAME, code_of,
};

/// How much is encrypted at a time: one TLS record.
const RECORD: usize = 16 * 1024;

pub(crate) trait Session: Send + Sync {
    /// Reads into `buf`; 0 means the peer said it has nothing more. An end
    /// without the peer saying so is an `UnexpectedEof` error: somebody could
    /// have cut the connection.
    fn read(&self, stream: &StreamOpaque, buf: &mut [u8]) -> Result<usize, i64>;
    fn write(&self, stream: &StreamOpaque, data: &[u8]) -> Result<(), i64>;
    /// Says there is nothing more to send, if the socket takes it at once.
    fn close(&self, socket: &TcpStream);
}

struct Client {
    connection: Mutex<ClientConnection>,
}

/// Runs the handshake with the server `host`, checking its certificate.
pub(crate) fn start(stream: &StreamOpaque, host: &[u8]) -> Result<Box<dyn Session>, i64> {
    let host = std::str::from_utf8(host).map_err(|_| TLS_NAME)?;
    // A name may end with a dot, which no certificate has.
    let host = host.strip_suffix('.').unwrap_or(host);
    let name = ServerName::try_from(host.to_string()).map_err(|_| TLS_NAME)?;
    let connection = ClientConnection::new(config()?, name).map_err(|error| tls_code(&error))?;
    let client = Client { connection: Mutex::new(connection) };
    while client.lock().is_handshaking() {
        client.flush(stream)?;
        if client.lock().is_handshaking() && !client.receive(stream)? {
            return Err(code_of(&ErrorKind::UnexpectedEof.into()));
        }
    }
    client.flush(stream)?;
    Ok(Box::new(client))
}

/// The one configuration every connection shares, sessions to resume
/// included.
fn config() -> Result<Arc<ClientConfig>, i64> {
    static CONFIG: OnceLock<Result<Arc<ClientConfig>, i64>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            // Deprecated for having no post-quantum key exchange. The other
            // provider, aws-lc-rs, needs more than a C compiler on some of
            // the targets the runtime is built for.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let builder = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|error| tls_code(&error))?;
            Ok(Arc::new(builder.with_root_certificates(roots()?).with_no_client_auth()))
        })
        .clone()
}

/// Mozilla's roots, or those of the PEM file `SSL_CERT_FILE` names.
fn roots() -> Result<RootCertStore, i64> {
    let Some(path) = std::env::var_os("SSL_CERT_FILE").filter(|path| !path.is_empty()) else {
        return Ok(webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect());
    };
    let certificates = CertificateDer::pem_file_iter(path).map_err(|_| TLS_ROOTS)?;
    let certificates: Vec<_> = certificates.collect::<Result<_, _>>().map_err(|_| TLS_ROOTS)?;
    let mut roots = RootCertStore::empty();
    // A system's file may hold old certificates that can't be used as roots.
    let (added, _) = roots.add_parsable_certificates(certificates);
    if added == 0 { Err(TLS_ROOTS) } else { Ok(roots) }
}

/// The socket without its vectored writes: std's plain ones ask for no
/// SIGPIPE when the peer is gone, and `writev` can't, so it would end the
/// program.
struct Plain<'a>(&'a TcpStream);

impl Write for Plain<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.write(data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Sends what the session has ready, as far as the socket takes it.
fn send(connection: &mut ClientConnection, socket: &TcpStream) -> std::io::Result<()> {
    while connection.wants_write() {
        if connection.write_tls(&mut Plain(socket))? == 0 {
            return Err(ErrorKind::WriteZero.into());
        }
    }
    Ok(())
}

impl Client {
    fn lock(&self) -> MutexGuard<'_, ClientConnection> {
        self.connection.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn flush(&self, stream: &StreamOpaque) -> Result<(), i64> {
        stream.retry(Interest::Write, |socket| send(&mut self.lock(), socket))
    }

    /// Takes in what the socket has. Returns whether it hasn't ended.
    fn receive(&self, stream: &StreamOpaque) -> Result<bool, i64> {
        let mut failed = None;
        let received = stream.retry(Interest::Read, |mut socket| {
            let mut connection = self.lock();
            // Another task may have read what this one is waiting for.
            if !connection.wants_read() {
                return Ok(1);
            }
            let received = connection.read_tls(&mut socket)?;
            failed = connection.process_new_packets().err();
            Ok(received)
        })?;
        if let Some(error) = failed {
            // The peer is told why, if it still listens.
            let _ = self.flush(stream);
            return Err(tls_code(&error));
        }
        Ok(received > 0)
    }
}

impl Session for Client {
    fn read(&self, stream: &StreamOpaque, buf: &mut [u8]) -> Result<usize, i64> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            // The guard is gone before the match's arms run.
            let read = self.lock().reader().read(buf);
            match read {
                Ok(count) => return Ok(count),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    self.receive(stream)?;
                    self.flush(stream)?;
                }
                Err(error) => return Err(code_of(&error)),
            }
        }
    }

    fn write(&self, stream: &StreamOpaque, data: &[u8]) -> Result<(), i64> {
        for record in data.chunks(RECORD) {
            let mut rest = record;
            while !rest.is_empty() {
                let taken = self.lock().writer().write(rest).map_err(|error| code_of(&error))?;
                rest = &rest[taken..];
                self.flush(stream)?;
            }
        }
        Ok(())
    }

    fn close(&self, socket: &TcpStream) {
        let mut connection = self.lock();
        connection.send_close_notify();
        // Nobody waits for the answer, and the peer may be gone already.
        let _ = send(&mut connection, socket);
    }
}

fn tls_code(error: &Error) -> i64 {
    match error {
        Error::InvalidCertificate(reason) => match reason {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => TLS_EXPIRED,
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => TLS_NOT_YET_VALID,
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => TLS_WRONG_NAME,
            CertificateError::UnknownIssuer => TLS_UNKNOWN_ISSUER,
            _ => TLS_BAD_CERTIFICATE,
        },
        Error::PeerIncompatible(_) => TLS_INCOMPATIBLE,
        Error::AlertReceived(_) => TLS_REFUSED,
        Error::InvalidMessage(_) => TLS_NOT_TLS,
        _ => TLS_FAILED,
    }
}
