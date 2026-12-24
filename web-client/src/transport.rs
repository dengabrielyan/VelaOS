use crate::error::TransportError;

/// Result of advancing a non-blocking connection attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectState {
    Pending,
    Connected,
}

/// Result of a non-blocking read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadStatus {
    WouldBlock,
    Eof,
    Data(usize),
}

/// Result of a non-blocking write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteStatus {
    WouldBlock,
    Written(usize),
}

/// A non-blocking byte stream to one remote host and port.
///
/// The implementation owns DNS resolution, TCP state and socket lifetime.
/// It must never block or call `NetStack::poll()` itself; the host main loop
/// pumps the network stack and then calls [`crate::HttpExchange::poll`].
pub trait Connection {
    fn poll_connect(&mut self, now_ms: u64) -> Result<ConnectState, TransportError>;

    /// Read already-available bytes. Never wait for the peer.
    fn read(&mut self, buf: &mut [u8]) -> Result<ReadStatus, TransportError>;

    /// Write as many bytes as the transport accepts now.
    fn write(&mut self, buf: &[u8]) -> Result<WriteStatus, TransportError>;

    /// Release the socket immediately. Must be idempotent.
    fn close(&mut self);

    /// Abort the connection after cancellation, timeout or an error.
    fn abort(&mut self) {
        self.close();
    }
}

/// Factory for non-blocking connections.
///
/// `host` is a canonical lowercase DNS name or IPv4 literal without a port;
/// IPv6 URLs are rejected by the URL parser until the guest stack supports
/// IPv6.
pub trait Transport {
    type Connection: Connection;

    fn open(&mut self, host: &str, port: u16, now_ms: u64) -> Result<Self::Connection, TransportError>;
}
