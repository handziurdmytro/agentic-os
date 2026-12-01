#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    #[error("{0} must not be empty")]
    EmptyId(&'static str),
    #[error("complexity must be 1..=5, got {0}")]
    InvalidComplexity(u8),
}

pub type Result<T> = std::result::Result<T, Error>;
