/// Everything that can go wrong in this crate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read log: {0}")]
    Io(#[from] std::io::Error),
    #[error("no dataflash messages found ({0} bytes unreadable)")]
    NoMessages(u64),
    #[error("log has no {0} messages")]
    UnknownMessage(String),
    #[error("{message} has no field {field}")]
    UnknownField { message: String, field: String },
    #[error("{message} has no instance {instance}")]
    UnknownInstance { message: String, instance: i64 },
    #[error("{message}.{field} is not numeric")]
    NotNumeric { message: String, field: String },
    #[error("{0} messages carry no timestamp")]
    NoTime(String),
    #[error("expression error at column {column}: {reason}")]
    Expression { column: usize, reason: String },
    #[error("no gyro data suitable for a spectrum")]
    NoGyroData,
}

pub type Result<T> = std::result::Result<T, Error>;
