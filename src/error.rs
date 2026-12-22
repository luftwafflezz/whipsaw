use std::fmt;

/// Everything that can stop a command.
#[derive(Debug)]
pub enum Error {
    /// A program whipsaw runs isn't installed.
    MissingDependency(String),
    /// A program or one of the steps of a rip failed.
    Failed(String),
    /// The request can't be carried out (no disc, bad option, finished rip).
    Refused(String),
    /// The disc has no entry in the AccurateRip database.
    EntryNotFound,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn failed(message: impl Into<String>) -> Self {
        Error::Failed(message.into())
    }

    pub fn refused(message: impl Into<String>) -> Self {
        Error::Refused(message.into())
    }

    /// The process exit code this error maps to.
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::MissingDependency(_) | Error::Failed(_) => 255,
            Error::Refused(_) | Error::EntryNotFound => 1,
        }
    }

    /// Turn a failure to start `program` into the right error.
    pub fn from_spawn(program: &str, error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::MissingDependency(program.to_string())
        } else {
            Error::Failed(format!("could not run {program}: {error}"))
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::MissingDependency(name) => write!(f, "missing dependency \"{name}\""),
            Error::Failed(message) | Error::Refused(message) => f.write_str(message),
            Error::EntryNotFound => f.write_str("AccurateRip entry not found"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Failed(error.to_string())
    }
}
