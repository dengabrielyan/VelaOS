use alloc::format;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::time::Duration;

use rustls::client::UnbufferedClientConnection;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{ServerName, UnixTime};
use rustls::time_provider::TimeProvider;
use rustls::unbuffered::{
    ConnectionState, EncodeError, EncodeTlsData, EncryptError, UnbufferedStatus, WriteTraffic,
};
use rustls::{ClientConfig, Error as RustlsError, RootCertStore};

use crate::error::{HttpError, TransportError};
use crate::transport::{Connection, ReadStatus, WriteStatus};

/// Time provider captured once per exchange from the caller-supplied Unix
/// timestamp. Missing time is rejected before a TLS connection starts.
#[derive(Debug)]
struct FixedTimeProvider {
    unix_seconds: u64,
}

impl TimeProvider for FixedTimeProvider {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(
            self.unix_seconds,
        )))
    }
}

pub(crate) fn build_client_config(
    roots: Arc<RootCertStore>,
    provider: Arc<CryptoProvider>,
    unix_seconds: u64,
) -> Result<Arc<ClientConfig>, HttpError> {
    let builder = ClientConfig::builder_with_details(
        provider,
        Arc::new(FixedTimeProvider {
            unix_seconds,
        }),
    );
    let builder = builder
        .with_safe_default_protocol_versions()
        .map_err(map_rustls_error)?;
    let mut config = builder
        .with_root_certificates(roots)
        .with_no_client_auth();
    // We only issue a GET over a fresh connection with `Connection: close`;
    // session resumption is disabled so no cross-origin state is shared.
    config.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(config))
}

/// Bounded, non-blocking rustls driver built on the `no_std` unbuffered API.
pub(crate) struct TlsSession {
    conn: UnbufferedClientConnection,
    incoming: Vec<u8>,
    max_incoming: usize,
    plain: Vec<u8>,
    plain_pos: usize,
    max_plain: usize,
    outgoing: Vec<u8>,
    outgoing_pos: usize,
    app_tx: Vec<u8>,
    app_tx_pos: usize,
    handshake_complete: bool,
    peer_closed: bool,
    transport_eof: bool,
    closed: bool,
}

impl TlsSession {
    pub(crate) fn new(
        config: Arc<ClientConfig>,
        host: &str,
        max_incoming: usize,
        max_plain: usize,
    ) -> Result<Self, HttpError> {
        let server_name = ServerName::try_from(host.to_string())
            .map_err(|_| HttpError::InvalidUrl("invalid TLS server name".into()))?;
        let conn = UnbufferedClientConnection::new(config, server_name)
            .map_err(map_rustls_error)?;
        Ok(Self {
            conn,
            incoming: Vec::new(),
            max_incoming,
            plain: Vec::new(),
            plain_pos: 0,
            max_plain,
            outgoing: Vec::new(),
            outgoing_pos: 0,
            app_tx: Vec::new(),
            app_tx_pos: 0,
            handshake_complete: false,
            peer_closed: false,
            transport_eof: false,
            closed: false,
        })
    }

    pub(crate) fn queue_app_data(&mut self, bytes: &[u8]) -> Result<(), HttpError> {
        let pending = self.app_tx.len().saturating_sub(self.app_tx_pos);
        if pending.saturating_add(bytes.len()) > 64 * 1024 {
            return Err(HttpError::Tls("application output buffer limit exceeded".into()));
        }
        if self.app_tx_pos > 0 && self.app_tx_pos == self.app_tx.len() {
            self.app_tx.clear();
            self.app_tx_pos = 0;
        }
        self.app_tx.extend_from_slice(bytes);
        Ok(())
    }

    pub(crate) fn read_plain(&mut self, out: &mut [u8]) -> usize {
        let available = self.plain.len().saturating_sub(self.plain_pos);
        let take = available.min(out.len());
        if take > 0 {
            out[..take].copy_from_slice(&self.plain[self.plain_pos..self.plain_pos + take]);
            self.plain_pos += take;
        }
        if self.plain_pos == self.plain.len() {
            self.plain.clear();
            self.plain_pos = 0;
        }
        take
    }

    pub(crate) fn plaintext_available(&self) -> usize {
        self.plain.len().saturating_sub(self.plain_pos)
    }

    pub(crate) fn handshake_complete(&self) -> bool {
        self.handshake_complete
    }

    pub(crate) fn transport_eof(&self) -> bool {
        self.transport_eof
    }

    /// Drive TLS record encoding/decoding and bounded socket I/O.
    ///
    /// Returns `true` if any cryptographic, buffer or transport progress was
    /// made. Never waits; returns `false` when blocked on the peer.
    pub(crate) fn poll<C: Connection>(&mut self, transport: &mut C) -> Result<bool, HttpError> {
        let mut progress = false;
        let mut steps = 0usize;
        const MAX_STEPS: usize = 48;

        while steps < MAX_STEPS {
            steps += 1;

            if self.outgoing_pos < self.outgoing.len() {
                let flushed = flush_outgoing(transport, &self.outgoing, &mut self.outgoing_pos)?;
                if flushed {
                    progress = true;
                }
                if self.outgoing_pos < self.outgoing.len() {
                    break;
                }
                self.outgoing.clear();
                self.outgoing_pos = 0;
            }

            if self.plain.len().saturating_sub(self.plain_pos) >= self.max_plain {
                break;
            }

            let mut discard_total: usize;
            let mut need_read = false;
            let mut stop_after = false;
            let mut rustls_error: Option<RustlsError> = None;
            let mut generated_output = false;
            let mut plain_limit_error = false;

            {
                let UnbufferedStatus { discard, state } =
                    self.conn.process_tls_records(&mut self.incoming);
                discard_total = discard;
                match state {
                    Ok(ConnectionState::EncodeTlsData(mut encode)) => {
                        let encoded = encode_record(&mut encode)?;
                        self.outgoing.extend_from_slice(&encoded);
                        generated_output = true;
                        progress = true;
                    }
                    Ok(ConnectionState::TransmitTlsData(transmit)) => {
                        // We only reach this state after the corresponding
                        // EncodeTlsData bytes have been flushed.
                        transmit.done();
                        progress = true;
                    }
                    Ok(ConnectionState::ReadTraffic(mut traffic)) => {
                        while let Some(record) = traffic.next_record() {
                            match record {
                                Ok(record) => {
                                    discard_total = discard_total.saturating_add(record.discard);
                                    let pending = self.plain.len().saturating_sub(self.plain_pos);
                                    if pending.saturating_add(record.payload.len()) > self.max_plain {
                                        plain_limit_error = true;
                                        break;
                                    }
                                    self.plain.extend_from_slice(record.payload);
                                    progress = true;
                                }
                                Err(error) => {
                                    rustls_error = Some(error);
                                    break;
                                }
                            }
                        }
                    }
                    Ok(ConnectionState::WriteTraffic(mut write)) => {
                        if !self.handshake_complete {
                            self.handshake_complete = true;
                            progress = true;
                        }
                        let pending = self.app_tx.len().saturating_sub(self.app_tx_pos);
                        if pending > 0 {
                            let take = pending.min(12 * 1024);
                            let chunk = &self.app_tx[self.app_tx_pos..self.app_tx_pos + take];
                            let encrypted = encrypt_chunk(&mut write, chunk)?;
                            self.app_tx_pos += take;
                            if self.app_tx_pos == self.app_tx.len() {
                                self.app_tx.clear();
                                self.app_tx_pos = 0;
                            }
                            self.outgoing.extend_from_slice(&encrypted);
                            generated_output = true;
                            progress = true;
                        } else if self.incoming.is_empty() {
                            need_read = true;
                            stop_after = true;
                        }
                    }
                    Ok(ConnectionState::BlockedHandshake) => {
                        need_read = true;
                    }
                    Ok(ConnectionState::PeerClosed) => {
                        self.peer_closed = true;
                        self.transport_eof = true;
                        progress = true;
                        stop_after = true;
                    }
                    Ok(ConnectionState::Closed) => {
                        self.closed = true;
                        self.peer_closed = true;
                        self.transport_eof = true;
                        progress = true;
                        stop_after = true;
                    }
                    Ok(ConnectionState::ReadEarlyData(_)) => {
                        return Err(HttpError::Tls("unexpected TLS early data".into()));
                    }
                    Ok(_) => {
                        return Err(HttpError::Tls("unsupported TLS connection state".into()));
                    }
                    Err(error) => {
                        rustls_error = Some(error);
                    }
                }
            }

            if discard_total > 0 {
                let amount = discard_total.min(self.incoming.len());
                self.incoming.drain(..amount);
            }
            if plain_limit_error {
                return Err(HttpError::Tls("TLS plaintext buffer limit exceeded".into()));
            }
            if let Some(error) = rustls_error {
                return Err(map_rustls_error(error));
            }
            if generated_output {
                continue;
            }
            if stop_after && !need_read {
                break;
            }
            if !need_read && !self.incoming.is_empty() {
                continue;
            }

            let mut buffer = [0u8; 8192];
            match transport.read(&mut buffer)? {
                ReadStatus::WouldBlock => break,
                ReadStatus::Eof => {
                    if !self.handshake_complete {
                        return Err(HttpError::Tls(
                            "connection closed during TLS handshake".into(),
                        ));
                    }
                    self.transport_eof = true;
                    progress = true;
                    break;
                }
                ReadStatus::Data(count) => {
                    if count == 0 {
                        continue;
                    }
                    if self.incoming.len().saturating_add(count) > self.max_incoming {
                        return Err(HttpError::Tls(
                            "TLS input buffer limit exceeded".into(),
                        ));
                    }
                    self.incoming.extend_from_slice(&buffer[..count]);
                    progress = true;
                }
            }
        }
        Ok(progress)
    }
}

fn flush_outgoing<C: Connection>(
    transport: &mut C,
    outgoing: &[u8],
    outgoing_pos: &mut usize,
) -> Result<bool, HttpError> {
    let mut progress = false;
    while *outgoing_pos < outgoing.len() {
        match transport.write(&outgoing[*outgoing_pos..])? {
            WriteStatus::WouldBlock => break,
            WriteStatus::Written(0) => {
                return Err(HttpError::Transport(TransportError::Io(
                    "transport wrote zero bytes".into(),
                )));
            }
            WriteStatus::Written(count) => {
                *outgoing_pos = outgoing_pos
                    .checked_add(count)
                    .ok_or_else(|| HttpError::Transport(TransportError::Io("write overflow".into())))?;
                if *outgoing_pos > outgoing.len() {
                    return Err(HttpError::Transport(TransportError::Io(
                        "transport reported more bytes than supplied".into(),
                    )));
                }
                progress = true;
            }
        }
    }
    Ok(progress)
}

fn encode_record(encode: &mut EncodeTlsData<'_, rustls::client::ClientConnectionData>) -> Result<Vec<u8>, HttpError> {
    let mut size = 32 * 1024usize;
    for _ in 0..3 {
        let mut out = Vec::new();
        out.resize(size, 0);
        match encode.encode(&mut out) {
            Ok(written) => {
                out.truncate(written);
                return Ok(out);
            }
            Err(EncodeError::InsufficientSize(required)) => {
                size = required.required_size;
            }
            Err(EncodeError::AlreadyEncoded) => {
                return Err(HttpError::Tls("TLS record already encoded".into()));
            }
        }
    }
    Err(HttpError::Tls("could not allocate enough space for TLS record".into()))
}

fn encrypt_chunk(
    write: &mut WriteTraffic<'_, rustls::client::ClientConnectionData>,
    plaintext: &[u8],
) -> Result<Vec<u8>, HttpError> {
    let mut size = 32 * 1024usize;
    for _ in 0..3 {
        let mut out = Vec::new();
        out.resize(size, 0);
        match write.encrypt(plaintext, &mut out) {
            Ok(written) => {
                out.truncate(written);
                return Ok(out);
            }
            Err(EncryptError::InsufficientSize(required)) => {
                size = required.required_size;
            }
            Err(EncryptError::EncryptExhausted) => {
                return Err(HttpError::Tls("TLS encrypter exhausted".into()));
            }
        }
    }
    Err(HttpError::Tls("could not allocate enough space for TLS record".into()))
}

pub(crate) fn map_rustls_error(error: RustlsError) -> HttpError {
    match error {
        RustlsError::InvalidCertificate(reason) => {
            HttpError::Certificate(format!("{reason}"))
        }
        RustlsError::NoCertificatesPresented => {
            HttpError::Certificate("peer sent no certificate".into())
        }
        RustlsError::UnsupportedNameType => {
            HttpError::Certificate("peer certificate uses an unsupported name type".into())
        }
        RustlsError::FailedToGetCurrentTime => HttpError::ClockUnavailable,
        RustlsError::FailedToGetRandomBytes => HttpError::EntropyUnavailable,
        other => HttpError::Tls(format!("{other}")),
    }
}
