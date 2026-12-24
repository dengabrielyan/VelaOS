// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Guest HTTP/1.1 and HTTPS client for RustOS.
//!
//! The crate is `no_std` + `alloc`, non-blocking and independent of host
//! networking. A guest network stack supplies [`Transport`]; URLs, HTTP
//! framing, redirects, limits, cancellation, timeouts and verified TLS
//! (certificate chain, server name and wall-clock validity) are implemented
//! here.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod client;
mod error;
mod http;
mod limits;
mod sink;
mod tls;
mod transport;
mod url;

pub use client::{
    CancelToken, HttpExchange, OwnedHttpExchange, Phase, PollOutcome, Progress, RequestOptions,
    WebClient,
};
pub use error::{AbortReason, HttpError, SinkError, TransportError};
pub use limits::{
    DEFAULT_MAX_BODY_BYTES, DEFAULT_MAX_HEADER_BYTES, DEFAULT_MAX_HEADERS, DEFAULT_MAX_REDIRECTS,
    DEFAULT_MAX_URL_BYTES, HARD_MAX_BODY_BYTES, Limits,
};
pub use sink::{
    choose_download_name, parse_content_disposition_filename, sanitize_filename, BodySink,
    DownloadFile, DownloadInfo, DownloadSink, Downloads, Header, MemorySink, ResponseMeta,
};
pub use transport::{ConnectState, Connection, ReadStatus, Transport, WriteStatus};
pub use url::{Scheme, Url, UrlError};

/// Re-exported only so the UEFI kernel adapter can implement the
/// `getrandom_backend="custom"` callback with the exact matching error type.
#[doc(hidden)]
pub use getrandom as __getrandom;
