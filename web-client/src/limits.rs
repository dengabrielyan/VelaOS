/// Default maximum response body accepted by [`Limits`].
pub const DEFAULT_MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;
/// Absolute maximum accepted even if a caller asks for more.
pub const HARD_MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Default URL limit.
pub const DEFAULT_MAX_URL_BYTES: usize = 2048;
/// Default total response-header limit (including informational responses).
pub const DEFAULT_MAX_HEADER_BYTES: usize = 16 * 1024;
/// Default header count limit.
pub const DEFAULT_MAX_HEADERS: usize = 64;
/// Default redirect limit.
pub const DEFAULT_MAX_REDIRECTS: u8 = 5;

/// Bounded resource and timeout policy for one or more HTTP exchanges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_url_bytes: usize,
    pub max_header_bytes: usize,
    pub max_headers: usize,
    pub max_chunk_line_bytes: usize,
    pub max_body_bytes: u64,
    pub max_redirects: u8,
    pub max_tls_in_bytes: usize,
    pub max_tls_plain_bytes: usize,
    pub connect_timeout_ms: u64,
    pub idle_timeout_ms: u64,
    pub total_timeout_ms: u64,
    pub max_operations_per_poll: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_url_bytes: DEFAULT_MAX_URL_BYTES,
            max_header_bytes: DEFAULT_MAX_HEADER_BYTES,
            max_headers: DEFAULT_MAX_HEADERS,
            max_chunk_line_bytes: 1024,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_tls_in_bytes: 128 * 1024,
            max_tls_plain_bytes: 128 * 1024,
            connect_timeout_ms: 10_000,
            idle_timeout_ms: 10_000,
            total_timeout_ms: 30_000,
            max_operations_per_poll: 16,
        }
    }
}

impl Limits {
    /// Clamp every value to a safe, finite range.
    pub fn clamped(mut self) -> Self {
        self.max_url_bytes = self.max_url_bytes.clamp(1, 8192);
        self.max_header_bytes = self.max_header_bytes.clamp(64, 64 * 1024);
        self.max_headers = self.max_headers.clamp(1, 256);
        self.max_chunk_line_bytes = self.max_chunk_line_bytes.clamp(8, 4096);
        self.max_body_bytes = self.max_body_bytes.min(HARD_MAX_BODY_BYTES);
        self.max_redirects = self.max_redirects.min(20);
        self.max_tls_in_bytes = self.max_tls_in_bytes.clamp(16 * 1024, 512 * 1024);
        self.max_tls_plain_bytes = self.max_tls_plain_bytes.clamp(4 * 1024, 256 * 1024);
        self.connect_timeout_ms = self.connect_timeout_ms.clamp(1, 600_000);
        self.idle_timeout_ms = self.idle_timeout_ms.clamp(1, 600_000);
        self.total_timeout_ms = self.total_timeout_ms.clamp(1, 3_600_000);
        self.max_operations_per_poll = self.max_operations_per_poll.clamp(1, 256);
        self
    }
}
