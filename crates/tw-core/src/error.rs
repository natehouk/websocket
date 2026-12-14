use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("unknown exchange: {0}")]
    UnknownExchange(String),
    #[error("invalid instrument: {0}")]
    InvalidInstrument(String),
    #[error("invalid order: {0}")]
    InvalidOrder(String),
}

pub type Result<T> = std::result::Result<T, CoreError>;
