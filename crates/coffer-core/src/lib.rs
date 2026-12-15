//! Types and logic shared by the Coffer server and the Coffer client.
//!
//! Nothing in this crate touches the network, the database or the operating
//! system, so it compiles (and is tested) on every platform.

pub mod api;
pub mod filename;
pub mod saves;
