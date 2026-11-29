//! Error type of aos-core.

/// Errors raised when constructing or validating core values.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// An id was empty.
    #[error("{0} must not be empty")]
    EmptyId(&'static str),
    /// A complexity outside 1..=5.
    #[error("complexity must be 1..=5, got {0}")]
    InvalidComplexity(u8),
}

/// Result alias for aos-core.
pub type Result<T> = std::result::Result<T, Error>;
