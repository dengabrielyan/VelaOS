use alloc::string::String;
use core::fmt;

/// Error returned by a network transport supplied to `web-client`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    Dns(String),
    NoRoute,
    Refused,
    Reset,
    Closed,
    Timeout,
    Unsupported(String),
    Io(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dns(reason) => write!(f, "DNS: {reason}"),
            Self::NoRoute => f.write_str("no route to host"),
            Self::Refused => f.write_str("connection refused"),
            Self::Reset => f.write_str("connection reset"),
            Self::Closed => f.write_str("connection closed"),
            Self::Timeout => f.write_str("transport timeout"),
            Self::Unsupported(what) => write!(f, "unsupported transport: {what}"),
            Self::Io(reason) => write!(f, "transport I/O: {reason}"),
        }
    }
}

impl core::error::Error for TransportError {}

/// Error returned by a response body sink (memory or Downloads storage).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SinkError {
    TooLarge,
    Storage(String),
    Rejected(String),
}

impl fmt::Display for SinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("sink capacity exceeded"),
            Self::Storage(reason) => write!(f, "storage: {reason}"),
            Self::Rejected(reason) => write!(f, "sink rejected body: {reason}"),
        }
    }
}

impl core::error::Error for SinkError {}

/// Why a body started earlier was aborted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbortReason {
    Cancelled,
    Timeout,
    TooLarge,
    Network,
    Tls,
    Protocol,
    Sink,
    Other,
}

/// Terminal error of an HTTP exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpError {
    InvalidUrl(String),
    UnsupportedUrl(String),
    ClockUnavailable,
    EntropyUnavailable,
    Transport(TransportError),
    ConnectTimeout,
    Timeout,
    Cancelled,
    Tls(String),
    /// Certificate chain, hostname or validity-time verification failed.
    Certificate(String),
    Protocol(String),
    HeaderTooLarge,
    BodyTooLarge { limit: u64 },
    TooManyRedirects { limit: u8 },
    InsecureRedirect(String),
    Sink(SinkError),
    Internal(String),
}

impl HttpError {
    pub fn is_certificate_error(&self) -> bool {
        matches!(self, Self::Certificate(_))
    }

    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout | Self::ConnectTimeout)
    }

    pub(crate) fn abort_reason(&self) -> AbortReason {
        match self {
            Self::Cancelled => AbortReason::Cancelled,
            Self::Timeout | Self::ConnectTimeout => AbortReason::Timeout,
            Self::BodyTooLarge { .. } | Self::HeaderTooLarge => AbortReason::TooLarge,
            Self::Transport(_) => AbortReason::Network,
            Self::Tls(_) | Self::Certificate(_) | Self::ClockUnavailable | Self::EntropyUnavailable => {
                AbortReason::Tls
            }
            Self::Protocol(_) | Self::InvalidUrl(_) | Self::UnsupportedUrl(_) | Self::InsecureRedirect(_) | Self::TooManyRedirects { .. } => {
                AbortReason::Protocol
            }
            Self::Sink(_) => AbortReason::Sink,
            Self::Internal(_) => AbortReason::Other,
        }
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(reason) => write!(f, "invalid URL: {reason}"),
            Self::UnsupportedUrl(reason) => write!(f, "unsupported URL: {reason}"),
            Self::ClockUnavailable => f.write_str("wall clock unavailable for certificate validation"),
            Self::EntropyUnavailable => f.write_str("entropy source unavailable"),
            Self::Transport(error) => write!(f, "{error}"),
            Self::ConnectTimeout => f.write_str("connect timeout"),
            Self::Timeout => f.write_str("operation timeout"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Tls(reason) => write!(f, "TLS error: {reason}"),
            Self::Certificate(reason) => write!(f, "certificate verification failed: {reason}"),
            Self::Protocol(reason) => write!(f, "HTTP protocol error: {reason}"),
            Self::HeaderTooLarge => f.write_str("response headers exceed limit"),
            Self::BodyTooLarge { limit } => write!(f, "response body exceeds {limit} bytes"),
            Self::TooManyRedirects { limit } => write!(f, "redirect limit ({limit}) exceeded"),
            Self::InsecureRedirect(location) => write!(f, "refusing HTTPS to HTTP redirect: {location}"),
            Self::Sink(error) => write!(f, "{error}"),
            Self::Internal(reason) => write!(f, "internal error: {reason}"),
        }
    }
}

impl core::error::Error for HttpError {}

impl From<TransportError> for HttpError {
    fn from(value: TransportError) -> Self {
        Self::Transport(value)
    }
}

impl From<SinkError> for HttpError {
    fn from(value: SinkError) -> Self {
        Self::Sink(value)
    }
}
