//! `start_tls` against a rustls server whose certificates are made here. The
//! roots come from `SSL_CERT_FILE`, read once, so every test shares one
//! authority.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

use paco_runtime_ffi::{
    PacoStr, StreamOpaque, paco_rt_init, paco_rt_os_error_kind, paco_rt_os_error_message, paco_rt_tcp_connect,
    paco_rt_tcp_read, paco_rt_tcp_stream_release, paco_rt_tcp_write, paco_rt_tls_start,
};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, date_time_ymd};
use rustls::pki_types::PrivateKeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

type Issuer = CertifiedIssuer<'static, KeyPair>;
type Server = StreamOwned<ServerConnection, TcpStream>;

fn authority(name: &str) -> Issuer {
    let mut params = CertificateParams::new(Vec::new()).expect("no names to reject");
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    CertifiedIssuer::self_signed(params, KeyPair::generate().expect("a key")).expect("a self-signed certificate")
}

/// The trusted authority, once `SSL_CERT_FILE` names its certificate and the
/// runtime is up.
fn trusted() -> &'static Issuer {
    static TRUSTED: OnceLock<Issuer> = OnceLock::new();
    TRUSTED.get_or_init(|| {
        let issuer = authority("trusted");
        let path = std::env::temp_dir().join(format!("paco-tls-{}.pem", std::process::id()));
        std::fs::write(&path, issuer.pem()).expect("write the authority's certificate");
        // SAFETY: every test comes here before it does anything else, so no
        // other thread uses the environment yet.
        unsafe { std::env::set_var("SSL_CERT_FILE", &path) };
        paco_rt_init();
        issuer
    })
}

fn certificate(name: &str) -> CertificateParams {
    CertificateParams::new(vec![name.to_string()]).expect("a valid name")
}

/// Serves one connection with a certificate from `issuer`.
fn serve(params: CertificateParams, issuer: &Issuer, talk: fn(Server)) -> (u16, JoinHandle<()>) {
    let key = KeyPair::generate().expect("a key");
    let chain = vec![params.signed_by(&key, issuer).expect("a certificate").der().clone()];
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the default versions")
        .with_no_client_auth()
        .with_single_cert(chain, PrivateKeyDer::try_from(key.serialize_der()).expect("a PKCS#8 key"))
        .expect("the certificate matches its key");
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = listener.local_addr().expect("a bound listener has an address").port();
    let server = std::thread::spawn(move || {
        let (socket, _) = listener.accept().expect("the client connects");
        talk(StreamOwned::new(ServerConnection::new(Arc::new(config)).expect("a valid configuration"), socket));
    });
    (port, server)
}

fn text(value: &str) -> PacoStr {
    PacoStr { ptr: value.as_ptr(), len: value.len() as i64 }
}

fn result(status: i32, payload: [u64; 2]) -> Result<[u64; 2], i64> {
    if status == 1 { Ok(payload) } else { Err(payload[0] as i64) }
}

struct Client(*const StreamOpaque);

impl Client {
    fn connect(port: u16) -> Self {
        let mut out = [0u64; 2];
        // SAFETY: the host is a live `PacoStr`, and `out` has room for the
        // payload.
        let status = unsafe { paco_rt_tcp_connect(&text("127.0.0.1"), port.into(), u64::MAX, out.as_mut_ptr().cast()) };
        Self(result(status, out).expect("connect")[0] as *const StreamOpaque)
    }

    fn start_tls(&self, host: &str) -> Result<(), i64> {
        let mut out = [0u64; 2];
        // SAFETY: the handle is live, and the rest as in `connect`.
        let status = unsafe { paco_rt_tls_start(&self.0, &text(host), out.as_mut_ptr().cast()) };
        result(status, out).map(|_| ())
    }

    fn write(&self, data: &[u8]) -> Result<(), i64> {
        let mut out = [0u64; 2];
        let data = PacoStr { ptr: data.as_ptr(), len: data.len() as i64 };
        // SAFETY: as in `start_tls`.
        let status = unsafe { paco_rt_tcp_write(&self.0, &data, out.as_mut_ptr().cast()) };
        result(status, out).map(|_| ())
    }

    fn read(&self) -> Result<Vec<u8>, i64> {
        let mut out = [0u64; 2];
        // SAFETY: as in `start_tls`.
        let status = unsafe { paco_rt_tcp_read(&self.0, 4096, out.as_mut_ptr().cast()) };
        let [ptr, len] = result(status, out)?;
        if len == 0 {
            return Ok(Vec::new());
        }
        // SAFETY: a read that isn't empty returns `len` bytes at `ptr`.
        Ok(unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) }.to_vec())
    }

    /// What arrives until the end, and how it ended.
    fn read_to_end(&self) -> (Vec<u8>, Result<(), i64>) {
        let mut all = Vec::new();
        loop {
            match self.read() {
                Ok(bytes) if bytes.is_empty() => return (all, Ok(())),
                Ok(bytes) => all.extend(bytes),
                Err(code) => return (all, Err(code)),
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: the handle came from `connect` and is released once.
        unsafe { paco_rt_tcp_stream_release(self.0.cast_mut()) };
    }
}

fn message(code: i64) -> String {
    let mut out = PacoStr { ptr: std::ptr::null(), len: 0 };
    // SAFETY: `out` is writable, and the runtime leaves a string in it.
    unsafe {
        paco_rt_os_error_message(code, &mut out);
        String::from_utf8_lossy(std::slice::from_raw_parts(out.ptr, out.len as usize)).into_owned()
    }
}

/// Reads four bytes at a time what the other side sends, which the kernel's
/// buffers can't hold, then sends it all back.
fn echo(mut server: Server) {
    let mut size = [0u8; 8];
    server.read_exact(&mut size).expect("the size");
    let mut data = vec![0u8; u64::from_le_bytes(size) as usize];
    server.read_exact(&mut data).expect("the data");
    server.write_all(&data).expect("the echo");
    server.conn.send_close_notify();
    server.flush().expect("the end");
}

#[test]
fn a_large_exchange_arrives_whole_and_ends_cleanly() {
    let (port, server) = serve(certificate("localhost"), trusted(), echo);
    let client = Client::connect(port);
    assert_eq!(client.start_tls("localhost"), Ok(()));
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();

    client.write(&(data.len() as u64).to_le_bytes()).expect("the size");
    client.write(&data).expect("the data");
    let (echoed, end) = client.read_to_end();

    assert!(echoed == data, "{} bytes of {}", echoed.len(), data.len());
    assert_eq!(end, Ok(()));
    server.join().expect("the server finishes");
}

#[test]
fn an_address_and_a_name_with_a_dot_at_the_end_are_checked_too() {
    for (name, host) in [("127.0.0.1", "127.0.0.1"), ("localhost", "localhost.")] {
        let (port, server) = serve(certificate(name), trusted(), |mut server| {
            let _ = server.flush();
        });
        assert_eq!(Client::connect(port).start_tls(host), Ok(()), "{host}");
        server.join().expect("the server finishes");
    }
}

#[test]
fn a_bad_certificate_is_refused_and_the_message_says_why() {
    let mut expired = certificate("localhost");
    expired.not_after = date_time_ymd(2020, 1, 1);
    let mut early = certificate("localhost");
    early.not_before = date_time_ymd(4000, 1, 1);
    let unknown = authority("unknown");
    let cases = [
        (expired, trusted(), "the server's certificate has expired"),
        (early, trusted(), "the server's certificate is not valid yet"),
        (certificate("example.com"), trusted(), "the server's certificate is for another name"),
        (certificate("localhost"), &unknown, "the server's certificate comes from an unknown issuer"),
    ];
    for (params, issuer, expected) in cases {
        let (port, server) = serve(params, issuer, |mut server| {
            let mut byte = [0u8; 1];
            assert!(server.read_exact(&mut byte).is_err(), "the client sent data to a server it can't trust");
        });
        let client = Client::connect(port);

        let code = client.start_tls("localhost").expect_err(expected);

        assert_eq!(message(code), expected);
        assert_eq!(paco_rt_os_error_kind(code), 15, "InvalidData");
        assert!(client.write(b"secret").is_err(), "sent in the clear after a handshake that failed");
        server.join().expect("the server finishes");
    }
}

#[test]
fn a_connection_cut_short_is_an_error_and_not_an_end() {
    let (port, server) = serve(certificate("localhost"), trusted(), |mut server| {
        server.write_all(b"half").expect("the first half");
        server.sock.shutdown(Shutdown::Write).expect("cut the connection");
    });
    let client = Client::connect(port);
    assert_eq!(client.start_tls("localhost"), Ok(()));

    let (received, end) = client.read_to_end();

    assert_eq!(received, b"half");
    assert_eq!(paco_rt_os_error_kind(end.expect_err("the end was not announced")), 16, "UnexpectedEof");
    server.join().expect("the server finishes");
}

#[test]
fn tls_starts_once() {
    let (port, server) = serve(certificate("localhost"), trusted(), |mut server| {
        let _ = server.flush();
    });
    let client = Client::connect(port);
    assert_eq!(client.start_tls("localhost"), Ok(()));

    assert!(client.start_tls("localhost").is_err());
    server.join().expect("the server finishes");
}

/// `writev` on a socket whose peer is gone raises SIGPIPE, which would end the
/// program: Rust's test harness ignores the signal, a Paco program doesn't.
#[cfg(unix)]
#[test]
fn writing_to_a_peer_that_is_gone_is_an_error_and_not_a_signal() {
    trusted();
    // SAFETY: no handler is installed; this restores what a program starts
    // with, which the other tests don't depend on.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let (port, server) = serve(certificate("localhost"), trusted(), |mut server| {
        server.flush().expect("the handshake");
    });
    let client = Client::connect(port);
    assert_eq!(client.start_tls("localhost"), Ok(()));
    server.join().expect("the server finishes");

    let failed = (0..1000).any(|_| client.write(&[0u8; 1024]).is_err());

    assert!(failed, "every write to a closed connection succeeded");
}
