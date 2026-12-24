//! Host-buildable `no_std` wrapper around the reusable icon module.
//!
//! When integrating into RustOS GUI, copy `icons.rs` from this folder to
//! `outputs/rustos/gui/src/icons.rs` instead of copying this wrapper.

#![no_std]

#[path = "../icons.rs"]
mod icons;

pub use icons::*;
