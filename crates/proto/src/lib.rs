mod error;
mod fields;
mod ir;
mod messages;
mod peek;
mod responses;
pub mod sealed;
pub mod sse;
pub mod translate;

pub use error::{DecodeError, ErrorBody, ErrorKind};
pub use peek::{Peek, peek};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Api {
    Messages,
    Responses,
}
