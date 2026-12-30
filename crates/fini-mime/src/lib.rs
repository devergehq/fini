//! fini-mime: mail-parser and mail-auth wrapper, header model, Authentication-Results
//! trust, HTML→text and raw source (14-platform-architecture "Crate layout"; 04 RDR).

pub mod authres;
pub use fini_core::fault;
pub mod headers;
pub mod invite;
pub mod localauth;
pub mod message;
pub mod metadata;
pub mod raw;
pub mod received;
pub mod text;
pub mod trust;

pub use message::ParsedMessage;
