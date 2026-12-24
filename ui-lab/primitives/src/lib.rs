//! Integer-only 2D pixel raster primitives for the RustOS GUI compositor.
//!
//! The crate is `no_std`, has no external dependencies, performs no allocation
//! and contains no floating-point arithmetic. Every clipped drawing routine
//! intersects with the surface bounds and active clip before touching memory;
//! [`Surface::clear`] is the sole full-surface operation and preserves the
//! active clip.
//!
//! # Model
//!
//! [`Surface`] wraps a caller-owned slice of 32-bit words. A word has the
//! little-endian BGRX byte layout used by RustOS (`[B, G, R, 0]` in memory,
//! `0x00RRGGBB` as a `u32`). Colours are represented separately by [`Rgb`]
//! and [`Rgba`], with rounded source-over blending.
//!
//! Drawing is split into coordinate-aligned fills and gradients, analytic
//! anti-aliased rounded rectangles (with optional border), 8-bit
//! [`AlphaMask`] compositing and an analytic soft drop shadow.
//!
//! # Example
//!
//! ```
//! use rustos_ui_primitives::{CornerRadii, Rect, Rgba, Surface};
//!
//! let mut words = [0u32; 64 * 64];
//! let mut surface = Surface::from_buffer(&mut words, 64, 64).unwrap();
//! surface.set_clip(Rect::new(0, 0, 64, 64));
//! surface.fill_rounded_rect_bordered(
//!     Rect::new(4, 4, 56, 56),
//!     CornerRadii::all(12),
//!     Rgba::from_hex(0x172033ff),
//!     1,
//!     Rgba::from_hex(0x3a4a66ff),
//! );
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod color;
mod geom;
mod mask;
mod shape;
mod surface;

pub use color::{Rgb, Rgba};
pub use geom::{CornerRadii, Rect};
pub use mask::AlphaMask;
pub use surface::{Shadow, Surface};

#[cfg(test)]
extern crate std;
