mod common;

use common::{ConnectStep, FakeDownloads, MockTransport, ReadStep, Script};
use rustos_web_client::{
    AbortReason, BodySink, CancelToken, DownloadSink, HttpError, Limits, MemorySink, PollOutcome,
    RequestOptions, ResponseMeta, SinkError, WebClient,
};

fn run_to_end<T: rustos_web_client::Transport>(
    exchange: &mut rustos_web_client::HttpExchange<'_, T>,
    transport: &mut T,
) -> Result<(), HttpError> {
    let mut now = 0u64;
    for _ in 0..20_000 {
        match exchange.poll(transport, now) {
            Ok(PollOutcome::Pending) => now = now.saturating_add(1),
            Ok(PollOutcome::Done) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    Err(HttpError::Timeout)
}

#[test]
fn follows_relative_redirect_and_streams_chunked_download() {
    let client = WebClient::new(Limits::default()).unwrap();
    let redirect = Script::new("example.test", 80).response(
        b"HTTP/1.1 302 Found\r\nLocation: /files/a/../final.txt\r\nContent-Length: 5\r\n\r\njunk!",
    );
    let final_response = Script::new("example.test", 80).reads([
        ReadStep::WouldBlock,
        ReadStep::Data(b"HTTP/1.1 103 Early Hints\r\nLink: </x.css>\r\n\r\n".to_vec()),
        ReadStep::WouldBlock,
        ReadStep::Data(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n"
                .to_vec(),
        ),
        ReadStep::WouldBlock,
        ReadStep::Data(b"5\r\npedia\r\n0\r\nX-Check: yes\r\n\r\n".to_vec()),
        ReadStep::Eof,
    ]);
    let mut transport = MockTransport::new([redirect, final_response]);
    let mut downloads = FakeDownloads::default();
    let mut sink = DownloadSink::new(&mut downloads, None);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/old", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(run_to_end(&mut exchange, &mut transport), Ok(()));

    let meta = exchange.meta().unwrap();
    assert_eq!(meta.status, 200);
    assert_eq!(meta.url.as_string(), "http://example.test/files/final.txt");
    assert_eq!(meta.content_type.as_deref(), Some("text/plain"));
    assert_eq!(meta.content_length, None);
    assert_eq!(meta.bytes, 9);
    assert_eq!(exchange.redirects(), 1);
    assert_eq!(exchange.progress().phase, rustos_web_client::Phase::Done);
    assert_eq!(exchange.progress().bytes_received, 9);
    drop(exchange);
    let info = sink.info().unwrap();
    assert_eq!(info.name, "final.txt");
    assert_eq!(info.bytes, 9);
    assert!(sink.is_finished());
    drop(sink);
    assert_eq!(transport.open_calls, 2);
    assert!(transport.closed(0));
    assert!(transport.closed(1));
    assert!(!transport.aborted(0), "redirect uses an orderly close");
    assert!(!transport.aborted(1), "successful download closes cleanly");

    let first_request = String::from_utf8(transport.written(0)).unwrap();
    assert!(first_request.starts_with("GET /old HTTP/1.1\r\nHost: example.test\r\n"));
    assert!(first_request.contains("Accept-Encoding: identity\r\n"));
    assert!(first_request.contains("Connection: close\r\n"));
    let second_request = String::from_utf8(transport.written(1)).unwrap();
    assert!(second_request.starts_with("GET /files/final.txt HTTP/1.1\r\n"));
    assert!(!second_request.contains("junk"));

    let log = downloads.log.lock().unwrap();
    assert_eq!(log.created, vec![("final.txt".into(), None)]);
    let body: Vec<u8> = log.files[0].chunks.iter().flatten().copied().collect();
    assert_eq!(body, b"Wikipedia");
    assert!(log.files[0].chunks.len() >= 2, "body must be streamed in parts");
    assert!(log.files[0].finished);
    assert!(!log.files[0].aborted);
}

#[test]
fn decodes_content_length_and_non_default_host_port() {
    let client = WebClient::new(Limits::default()).unwrap();
    let script = Script::new("example.test", 8080).reads([
        ReadStep::Data(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n".to_vec()),
        ReadStep::WouldBlock,
        ReadStep::Data(b"he".to_vec()),
        ReadStep::Data(b"llo".to_vec()),
        ReadStep::Eof,
    ]);
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>(
            "http://example.test:8080/a?x=1",
            RequestOptions {
                accept: Some("text/html".into()),
                user_agent: Some("TestAgent/2".into()),
                preferred_filename: Some("page.html".into()),
                ..RequestOptions::default()
            },
            None,
            &mut sink,
        )
        .unwrap();
    assert_eq!(run_to_end(&mut exchange, &mut transport), Ok(()));
    drop(exchange);
    assert_eq!(sink.bytes(), b"hello");
    let meta = sink.meta().unwrap();
    assert_eq!(meta.status, 200);
    assert_eq!(meta.content_length, Some(5));
    assert_eq!(meta.bytes, 5);
    let request = String::from_utf8(transport.written(0)).unwrap();
    assert!(request.starts_with("GET /a?x=1 HTTP/1.1\r\nHost: example.test:8080\r\n"));
    assert!(request.contains("User-Agent: TestAgent/2\r\n"));
    assert!(request.contains("Accept: text/html\r\n"));
}

#[test]
fn close_delimited_body_finishes_on_eof() {
    let client = WebClient::new(Limits::default()).unwrap();
    let script = Script::new("example.test", 80).reads([
        ReadStep::Data(b"HTTP/1.0 200 OK\r\n\r\nstream".to_vec()),
        ReadStep::Eof,
    ]);
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(run_to_end(&mut exchange, &mut transport), Ok(()));
    drop(exchange);
    assert_eq!(sink.bytes(), b"stream");
}

#[test]
fn declared_body_over_limit_is_rejected_before_creating_download() {
    let mut limits = Limits::default();
    limits.max_body_bytes = 16;
    let client = WebClient::new(limits).unwrap();
    let script = Script::new("example.test", 80)
        .response(b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\n01234567890123456789012345678901");
    let mut transport = MockTransport::new([script]);
    let mut downloads = FakeDownloads::default();
    let mut sink = DownloadSink::new(&mut downloads, Some("big.bin"));
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/big.bin", RequestOptions::default(), None, &mut sink)
        .unwrap();
    let error = run_to_end(&mut exchange, &mut transport).unwrap_err();
    assert_eq!(error, HttpError::BodyTooLarge { limit: 16 });
    drop(exchange);
    assert!(sink.is_aborted());
    drop(sink);
    assert!(downloads.log.lock().unwrap().files.is_empty());
    assert!(transport.closed(0));
}

#[test]
fn non_success_status_never_creates_download_file() {
    let client = WebClient::new(Limits::default()).unwrap();
    let script = Script::new("example.test", 80)
        .response(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nnot found");
    let mut transport = MockTransport::new([script]);
    let mut downloads = FakeDownloads::default();
    let mut sink = DownloadSink::new(&mut downloads, Some("missing.bin"));
    let mut exchange = client
        .start_get::<MockTransport>(
            "http://example.test/missing.bin",
            RequestOptions::default(),
            None,
            &mut sink,
        )
        .unwrap();
    let error = run_to_end(&mut exchange, &mut transport).unwrap_err();
    assert!(matches!(error, HttpError::Sink(SinkError::Rejected(_))));
    drop(exchange);
    assert!(sink.is_aborted());
    drop(sink);
    assert!(downloads.log.lock().unwrap().files.is_empty());
}

#[test]
fn streams_download_larger_than_48k_in_parts() {
    let client = WebClient::new(Limits::default()).unwrap();
    let body: Vec<u8> = (0..70_000usize)
        .map(|index| ((index * 37 + 11) % 251) as u8)
        .collect();
    let mut wire = Vec::new();
    wire.extend_from_slice(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    );
    wire.extend_from_slice(&body);
    let mut steps = Vec::new();
    for chunk in wire.chunks(4096) {
        steps.push(ReadStep::Data(chunk.to_vec()));
        steps.push(ReadStep::WouldBlock);
    }
    steps.push(ReadStep::Eof);
    let script = Script::new("example.test", 80).reads(steps);
    let mut transport = MockTransport::new([script]);
    let mut downloads = FakeDownloads::default();
    let mut sink = DownloadSink::new(&mut downloads, Some("large.bin"));
    let mut exchange = client
        .start_get::<MockTransport>(
            "http://example.test/large.bin",
            RequestOptions::default(),
            None,
            &mut sink,
        )
        .unwrap();
    assert_eq!(run_to_end(&mut exchange, &mut transport), Ok(()));
    drop(exchange);
    assert_eq!(sink.bytes(), body.len() as u64);
    let info = sink.info().unwrap().clone();
    assert_eq!(info.bytes, body.len() as u64);
    assert!(sink.is_finished());
    drop(sink);
    let log = downloads.log.lock().unwrap();
    assert_eq!(log.files.len(), 1);
    assert!(log.files[0].finished);
    assert!(log.files[0].chunks.len() > 8, "body must be written incrementally");
    let received: Vec<u8> = log.files[0].chunks.iter().flatten().copied().collect();
    assert_eq!(received, body);
}

#[test]
fn chunked_limit_aborts_partial_download() {
    let mut limits = Limits::default();
    limits.max_body_bytes = 8;
    let client = WebClient::new(limits).unwrap();
    let script = Script::new("example.test", 80).reads([
        ReadStep::Data(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n".to_vec()),
        ReadStep::WouldBlock,
        ReadStep::Data(b"8\r\n01234567\r\n0\r\n\r\n".to_vec()),
        ReadStep::Eof,
    ]);
    let mut transport = MockTransport::new([script]);
    let mut downloads = FakeDownloads::default();
    let mut sink = DownloadSink::new(&mut downloads, Some("part.bin"));
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/part.bin", RequestOptions::default(), None, &mut sink)
        .unwrap();
    let error = run_to_end(&mut exchange, &mut transport).unwrap_err();
    assert_eq!(error, HttpError::BodyTooLarge { limit: 8 });
    drop(exchange);
    let log = downloads.log.lock().unwrap();
    assert_eq!(log.files.len(), 1);
    assert!(log.files[0].aborted);
    assert!(!log.files[0].finished);
    assert!(log.files[0].chunks.is_empty());
}

#[test]
fn pre_cancelled_request_never_opens_socket() {
    let client = WebClient::new(Limits::default()).unwrap();
    let mut transport = MockTransport::new(Vec::new());
    let token = CancelToken::new();
    token.cancel();
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>(
            "http://example.test/",
            RequestOptions {
                cancel: Some(token),
                ..RequestOptions::default()
            },
            None,
            &mut sink,
        )
        .unwrap();
    assert_eq!(
        exchange.poll(&mut transport, 0),
        Err(HttpError::Cancelled)
    );
    drop(exchange);
    assert_eq!(transport.open_calls, 0);
    assert!(sink.is_aborted());
}

struct CancellingSink {
    token: CancelToken,
    inner: MemorySink,
    aborted_with: Option<AbortReason>,
}

impl BodySink for CancellingSink {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError> {
        self.inner.begin(meta)
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        let result = self.inner.write(chunk);
        self.token.cancel();
        result
    }

    fn finish(&mut self, total: u64) -> Result<(), SinkError> {
        self.inner.finish(total)
    }

    fn abort(&mut self, reason: AbortReason) {
        self.aborted_with = Some(reason);
        self.inner.abort(reason);
    }
}

#[test]
fn cancellation_during_body_calls_abort_once() {
    let client = WebClient::new(Limits::default()).unwrap();
    let script = Script::new("example.test", 80).reads([
        ReadStep::Data(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc".to_vec()),
        ReadStep::Data(b"defghi".to_vec()),
        ReadStep::WouldBlock,
        ReadStep::Data(b"j".to_vec()),
        ReadStep::Eof,
    ]);
    let mut transport = MockTransport::new([script]);
    let token = CancelToken::new();
    let mut sink = CancellingSink {
        token: token.clone(),
        inner: MemorySink::new(64),
        aborted_with: None,
    };
    let mut exchange = client
        .start_get::<MockTransport>(
            "http://example.test/",
            RequestOptions {
                cancel: Some(token),
                ..RequestOptions::default()
            },
            None,
            &mut sink,
        )
        .unwrap();
    let error = run_to_end(&mut exchange, &mut transport).unwrap_err();
    assert_eq!(error, HttpError::Cancelled);
    drop(exchange);
    assert_eq!(sink.aborted_with, Some(AbortReason::Cancelled));
    assert!(sink.inner.is_aborted());
    assert!(transport.closed(0));
    assert!(transport.aborted(0));
}

#[test]
fn connect_idle_and_total_timeouts_are_enforced() {
    let mut limits = Limits::default();
    limits.connect_timeout_ms = 5;
    limits.idle_timeout_ms = 5;
    limits.total_timeout_ms = 30;
    let client = WebClient::new(limits.clone()).unwrap();

    let script = Script::new("example.test", 80)
        .connect([ConnectStep::Pending, ConnectStep::Pending, ConnectStep::Pending]);
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(exchange.poll(&mut transport, 0), Ok(PollOutcome::Pending));
    assert_eq!(exchange.poll(&mut transport, 2), Ok(PollOutcome::Pending));
    assert_eq!(exchange.poll(&mut transport, 5), Err(HttpError::ConnectTimeout));
    drop(exchange);
    assert!(sink.is_aborted());

    let script = Script::new("example.test", 80).reads([
        ReadStep::Data(b"HTTP/1.1 200 OK\r\n".to_vec()),
        ReadStep::WouldBlock,
        ReadStep::WouldBlock,
    ]);
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(exchange.poll(&mut transport, 100), Ok(PollOutcome::Pending));
    assert_eq!(exchange.poll(&mut transport, 104), Ok(PollOutcome::Pending));
    assert_eq!(exchange.poll(&mut transport, 105), Err(HttpError::Timeout));

    limits.connect_timeout_ms = 100;
    limits.idle_timeout_ms = 100;
    limits.total_timeout_ms = 12;
    let client = WebClient::new(limits).unwrap();
    let script = Script::new("example.test", 80).reads([
        ReadStep::Data(b"HTTP/1.1 200 OK\r\n".to_vec()),
        ReadStep::WouldBlock,
        ReadStep::WouldBlock,
    ]);
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(exchange.poll(&mut transport, 0), Ok(PollOutcome::Pending));
    assert_eq!(exchange.poll(&mut transport, 11), Ok(PollOutcome::Pending));
    assert_eq!(exchange.poll(&mut transport, 12), Err(HttpError::Timeout));
}

#[test]
fn redirect_limits_downgrade_and_https_time_are_enforced() {
    let mut limits = Limits::default();
    limits.max_redirects = 2;
    let client = WebClient::new(limits).unwrap();
    let scripts: Vec<_> = (0..3)
        .map(|_| {
            Script::new("example.test", 80)
                .response(b"HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n")
        })
        .collect();
    let mut transport = MockTransport::new(scripts);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/loop", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(
        run_to_end(&mut exchange, &mut transport),
        Err(HttpError::TooManyRedirects { limit: 2 })
    );
    drop(exchange);
    assert!(sink.is_aborted());

    let script = Script::new("example.test", 80)
        .response(b"HTTP/1.1 302 Found\r\nLocation: https://secure.test/\r\nContent-Length: 0\r\n\r\n");
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(
        run_to_end(&mut exchange, &mut transport),
        Err(HttpError::ClockUnavailable)
    );
}

#[test]
fn malformed_and_truncated_responses_abort_sink() {
    let client = WebClient::new(Limits::default()).unwrap();
    let script = Script::new("example.test", 80).reads([
        ReadStep::Data(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nab".to_vec()),
        ReadStep::Eof,
    ]);
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/", RequestOptions::default(), None, &mut sink)
        .unwrap();
    let error = run_to_end(&mut exchange, &mut transport).unwrap_err();
    assert!(matches!(error, HttpError::Protocol(_)));
    drop(exchange);
    assert!(sink.is_aborted());
    assert!(transport.aborted(0));
}

#[test]
fn partial_writes_and_write_would_block_progress() {
    let client = WebClient::new(Limits::default()).unwrap();
    let mut script = Script::new("example.test", 80)
        .response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
    script.write_blocks = [true, false, true, false].into_iter().collect();
    script.write_limit = 5;
    let mut transport = MockTransport::new([script]);
    let mut sink = MemorySink::new(64);
    let mut exchange = client
        .start_get::<MockTransport>("http://example.test/", RequestOptions::default(), None, &mut sink)
        .unwrap();
    assert_eq!(run_to_end(&mut exchange, &mut transport), Ok(()));
    drop(exchange);
    assert_eq!(sink.bytes(), b"ok");
    assert!(String::from_utf8(transport.written(0))
        .unwrap()
        .contains("GET / HTTP/1.1"));
}
