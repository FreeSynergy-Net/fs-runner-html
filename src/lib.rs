//! `fs-runner-html`: HTML/CSS in, an RGBA8 picture out. The contract `render.capnp` (fs-interfaces) over a Unix socket, with the
//! engine (Blitz, CPU painter) behind an adapter. No network, no script, no GPU.
//!
//! Interface status: draft (ADR 0045).
//!
//! Pattern: Facade - this file only declares modules.

#![warn(clippy::pedantic)]
// The generated `Server` trait is async for every method, also those that never wait; the viewport casts are range-checked by `limits`.
#![allow(
    clippy::missing_errors_doc,
    clippy::unused_async_trait_impl,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

pub mod engine;
pub mod error;
pub mod limits;
pub mod net;
pub mod service;
