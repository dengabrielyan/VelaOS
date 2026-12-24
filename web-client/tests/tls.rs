use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{RootCertStore, ServerConfig, ServerConnection, Stream};
use rustos_web_client::{
    HttpError, Limits, MemorySink, PollOutcome, ReadStatus, Transport, TransportError,
    WebClient, WriteStatus,
};

const FIXED_VALID_TIME: u64 = 1_767_225_600; // 2026-01-01 UTC

struct StdTransport;

impl Transport for StdTransport {
    type Connection = StdConnection;

    fn open(
        &mut self,
        host: &str,
        port: u16,
        _now_ms: u64,
    ) -> Result<Self::Connection, TransportError> {
        let mut last_error = None;
        let addresses = (host, port)
            .to_socket_addrs()
            .map_err(|error| TransportError::Dns(error.to_string()))?;
        for address in addresses {
            match TcpStream::connect(address) {
                Ok(stream) => {
                    stream
                        .set_nonblocking(true)
                        .map_err(|error| TransportError::Io(error.to_string()))?;
                    return Ok(StdConnection { stream });
                }
                Err(error) => last_error = Some(error),
            }
        }
        let reason = last_error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "DNS returned no address".into());
        Err(TransportError::Io(reason))
    }
}

struct StdConnection {
    stream: TcpStream,
}

impl rustos_web_client::Connection for StdConnection {
    fn poll_connect(
        &mut self,
        _now_ms: u64,
    ) -> Result<rustos_web_client::ConnectState, TransportError> {
        Ok(rustos_web_client::ConnectState::Connected)
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<ReadStatus, TransportError> {
        match self.stream.read(buf) {
            Ok(0) => Ok(ReadStatus::Eof),
            Ok(count) => Ok(ReadStatus::Data(count)),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Ok(ReadStatus::WouldBlock)
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                Ok(ReadStatus::WouldBlock)
            }
            Err(error) => Err(TransportError::Io(error.to_string())),
        }
    }

    fn write(&mut self, buf: &[u8]) -> Result<WriteStatus, TransportError> {
        match self.stream.write(buf) {
            Ok(0) => Ok(WriteStatus::WouldBlock),
            Ok(count) => Ok(WriteStatus::Written(count)),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Ok(WriteStatus::WouldBlock)
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                Ok(WriteStatus::WouldBlock)
            }
            Err(error) => Err(TransportError::Io(error.to_string())),
        }
    }

    fn close(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

fn roots_with_test_ca() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(include_bytes!("fixtures/ca.der").to_vec()))
        .unwrap();
    roots
}

fn spawn_tls_server(
    cert: &'static [u8],
    key: &'static [u8],
    response: &'static [u8],
) -> (u16, thread::JoinHandle<Result<Vec<u8>, String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let provider = Arc::new(rustls_rustcrypto::provider());
    let certs = vec![CertificateDer::from(cert.to_vec())];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec()));
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
    let handle = thread::spawn(move || -> Result<Vec<u8>, String> {
        let (stream, _) = listener.accept().map_err(|error| error.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut connection =
            ServerConnection::new(Arc::new(config)).map_err(|error| error.to_string())?;
        let mut stream = stream;
        let mut tls = Stream::new(&mut connection, &mut stream);
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        loop {
            match tls.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                    if request.len() > 32 * 1024 {
                        return Err("request too large".into());
                    }
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        tls.write_all(response).map_err(|error| error.to_string())?;
        tls.flush().map_err(|error| error.to_string())?;
        Ok(request)
    });
    (port, handle)
}

fn poll_with_wait(
    exchange: &mut rustos_web_client::HttpExchange<'_, StdTransport>,
    transport: &mut StdTransport,
    timeout_ms: u64,
) -> Result<(), HttpError> {
    let mut now = 0u64;
    while now < timeout_ms {
        match exchange.poll(transport, now) {
            Ok(PollOutcome::Pending) => {
                now += 1;
                thread::sleep(Duration::from_millis(1));
            }
            Ok(PollOutcome::Done) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    Err(HttpError::Timeout)
}

fn run_tls_fetch(
    cert_response: (&'static [u8], &'static [u8], &'static [u8]),
    url_host: &str,
    wall_time: Option<u64>,
) -> (Result<Vec<u8>, HttpError>, Option<u16>) {
    let (port, handle) = spawn_tls_server(cert_response.0, cert_response.1, cert_response.2);
    let client = WebClient::with_roots(Limits::default(), roots_with_test_ca()).unwrap();
    let mut transport = StdTransport;
    let mut sink = MemorySink::new(16 * 1024);
    let url = format!("https://{url_host}:{port}/tls-test");
    let mut exchange = match client.start_get::<StdTransport>(
        &url,
        Default::default(),
        wall_time,
        &mut sink,
    ) {
        Ok(exchange) => exchange,
        Err(error) => {
            let _ = handle.join();
            return (Err(error), None);
        }
    };
    let poll_result = poll_with_wait(&mut exchange, &mut transport, 5000);
    let status = exchange.status();
    drop(exchange);
    let _ = handle.join();
    let bytes = sink.bytes().to_vec();
    match poll_result {
        Ok(()) => (Ok(bytes), status),
        Err(error) => (Err(error), None),
    }
}

#[test]
fn https_local_good_certificate_fetches_body() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello tls!!";
    let (port, handle) = spawn_tls_server(
        include_bytes!("fixtures/good.der"),
        include_bytes!("fixtures/good.key.der"),
        response,
    );
    let client = WebClient::with_roots(Limits::default(), roots_with_test_ca()).unwrap();
    let mut transport = StdTransport;
    let mut sink = MemorySink::new(1024);
    let url = format!("https://localhost:{port}/hello");
    let mut exchange = client
        .start_get::<StdTransport>(
            &url,
            Default::default(),
            Some(FIXED_VALID_TIME),
            &mut sink,
        )
        .unwrap();
    poll_with_wait(&mut exchange, &mut transport, 5000).unwrap();
    assert_eq!(exchange.meta().unwrap().status, 200);
    assert_eq!(exchange.meta().unwrap().bytes, 11);
    drop(exchange);
    assert_eq!(sink.bytes(), b"hello tls!!");
    let request = handle.join().unwrap().unwrap();
    let request = String::from_utf8(request).unwrap();
    assert!(request.starts_with("GET /hello HTTP/1.1\r\n"));
    assert!(request.contains("Host: localhost:"));
}

#[test]
fn https_rejects_untrusted_certificate() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    let (result, _) = run_tls_fetch(
        (
            include_bytes!("fixtures/untrusted.der"),
            include_bytes!("fixtures/untrusted.key.der"),
            response,
        ),
        "localhost",
        Some(FIXED_VALID_TIME),
    );
    let error = result.unwrap_err();
    assert!(error.is_certificate_error(), "got {error:?}");
}

#[test]
fn https_rejects_wrong_hostname() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    let (result, _) = run_tls_fetch(
        (
            include_bytes!("fixtures/wrong.der"),
            include_bytes!("fixtures/wrong.key.der"),
            response,
        ),
        "localhost",
        Some(FIXED_VALID_TIME),
    );
    let error = result.unwrap_err();
    assert!(error.is_certificate_error(), "got {error:?}");
}

#[test]
fn https_rejects_expired_certificate() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    let (result, _) = run_tls_fetch(
        (
            include_bytes!("fixtures/expired.der"),
            include_bytes!("fixtures/expired.key.der"),
            response,
        ),
        "localhost",
        Some(FIXED_VALID_TIME),
    );
    let error = result.unwrap_err();
    assert!(error.is_certificate_error(), "got {error:?}");
}

#[test]
fn https_refuses_redirect_to_plain_http() {
    let response = b"HTTP/1.1 302 Found\r\nLocation: http://example.com/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (port, handle) = spawn_tls_server(
        include_bytes!("fixtures/good.der"),
        include_bytes!("fixtures/good.key.der"),
        response,
    );
    let client = WebClient::with_roots(Limits::default(), roots_with_test_ca()).unwrap();
    let mut transport = StdTransport;
    let mut sink = MemorySink::new(1024);
    let url = format!("https://localhost:{port}/secure");
    let mut exchange = client
        .start_get::<StdTransport>(
            &url,
            Default::default(),
            Some(FIXED_VALID_TIME),
            &mut sink,
        )
        .unwrap();
    let error = poll_with_wait(&mut exchange, &mut transport, 5000).unwrap_err();
    let _ = handle.join();
    assert_eq!(
        error,
        HttpError::InsecureRedirect("http://example.com/plain".into())
    );
    drop(exchange);
    assert!(sink.is_aborted());
}

#[test]
fn https_requires_wall_clock() {
    let client = WebClient::with_roots(Limits::default(), roots_with_test_ca()).unwrap();
    let mut sink = MemorySink::new(64);
    let error = client
        .start_get::<StdTransport>(
            "https://localhost/",
            Default::default(),
            None,
            &mut sink,
        )
        .err()
        .unwrap();
    assert_eq!(error, HttpError::ClockUnavailable);
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
#[ignore = "requires public Internet; run explicitly with --ignored"]
fn public_https_page_and_controlled_download() {
    let client = WebClient::new(Limits::default()).unwrap();
    let wall = Some(now_unix());
    let mut transport = StdTransport;

    let mut page_sink = MemorySink::new(256 * 1024);
    let mut page_exchange = client
        .start_get::<StdTransport>(
            "https://example.com/",
            Default::default(),
            wall,
            &mut page_sink,
        )
        .unwrap();
    poll_with_wait(&mut page_exchange, &mut transport, 25_000).unwrap();
    assert_eq!(page_exchange.meta().unwrap().status, 200);
    let page_meta = page_exchange.meta().unwrap().clone();
    drop(page_exchange);
    let page = String::from_utf8_lossy(page_sink.bytes()).to_ascii_lowercase();
    assert!(page.contains("example domain"), "unexpected page body: {} bytes", page_sink.bytes().len());
    assert_eq!(page_meta.url.host(), "example.com");

    // Controlled download: a stable public text file fetched through the same
    // verified HTTPS path and streamed into a file sink.
    let mut download_sink = MemorySink::new(128 * 1024);
    let mut download_exchange = client
        .start_get::<StdTransport>(
            "https://raw.githubusercontent.com/rust-lang/rust/master/LICENSE-MIT",
            Default::default(),
            wall,
            &mut download_sink,
        )
        .unwrap();
    poll_with_wait(&mut download_exchange, &mut transport, 25_000).unwrap();
    let download_meta = download_exchange.meta().unwrap();
    assert_eq!(download_meta.status, 200);
    let expected_len = download_meta.content_length;
    drop(download_exchange);
    let body = String::from_utf8_lossy(download_sink.bytes());
    assert!(body.contains("Permission is hereby granted, free of charge"));
    if let Some(expected) = expected_len {
        assert_eq!(download_sink.bytes().len() as u64, expected);
    }
    eprintln!(
        "PUBLIC_OK example.com_bytes={} download_bytes={} download_sha256_input_len={}",
        page_sink.bytes().len(),
        download_sink.bytes().len(),
        download_sink.bytes().len()
    );
}
