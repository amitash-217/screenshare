//! H.264 with Media Foundation on Windows. The stream header rewrite (`sps`) is plain code and is tested anywhere.
pub mod convert;
pub mod sps;

#[cfg(windows)]
pub mod capture;

#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod encoder;
#[cfg(windows)]
pub use decoder::{Decoder, Picture};
#[cfg(windows)]
pub use encoder::{Config, Encoder, Frame};
