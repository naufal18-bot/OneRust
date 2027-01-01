use onerust_graph::GraphError;
use thiserror::Error;

/// Typed domain errors for metadata cache, sparse storage, scheduler, and sync engines.
#[derive(Debug, Error)]
pub enum CacheError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("database error: {0}")]
    Db(String),

    #[error("graph error: {0}")]
    Graph(#[from] GraphError),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("already exists: {0}")]
    AlreadyExists(String),

    #[error("directory not empty: {0}")]
    NotEmpty(String),

    #[error("is a directory: {0}")]
    IsDir(String),

    #[error("not a directory: {0}")]
    NotDir(String),

    #[error("read-only filesystem (offline): {0}")]
    ReadOnly(String),

    #[error("checksum mismatch: {0}")]
    HashMismatch(String),

    #[error("operation canceled")]
    Canceled,

    #[error("operation timed out")]
    TimedOut,

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("cloud-only item not hydrated locally: {0}")]
    CloudOnly(String),
}

impl CacheError {
    pub fn to_libc_errno(&self) -> i32 {
        match self {
            Self::Io(io_err) => io_err.raw_os_error().unwrap_or(libc::EIO),
            Self::NotFound(_) => libc::ENOENT,
            Self::AlreadyExists(_) => libc::EEXIST,
            Self::NotEmpty(_) => libc::ENOTEMPTY,
            Self::IsDir(_) => libc::EISDIR,
            Self::NotDir(_) => libc::ENOTDIR,
            Self::ReadOnly(_) => libc::EROFS,
            Self::HashMismatch(_) => libc::EIO,
            Self::Canceled => libc::EINTR,
            Self::TimedOut => libc::ETIMEDOUT,
            Self::Unsupported(_) => libc::EOPNOTSUPP,
            Self::InvalidArgument(_) => libc::EINVAL,
            Self::CloudOnly(_) => libc::ENODATA,
            Self::Db(_) => libc::EIO,
            Self::Graph(g) => match g {
                GraphError::NotFound(_) => libc::ENOENT,
                GraphError::Conflict(_) | GraphError::ResourceModified(_) => libc::EEXIST,
                GraphError::Unauthorized(_) => libc::EACCES,
                GraphError::Offline(_) => libc::ENETUNREACH,
                GraphError::Throttled { .. } => libc::EAGAIN,
                _ => libc::EREMOTEIO,
            },
        }
    }
}

impl From<redb::Error> for CacheError {
    fn from(err: redb::Error) -> Self {
        Self::Db(err.to_string())
    }
}

impl From<redb::DatabaseError> for CacheError {
    fn from(err: redb::DatabaseError) -> Self {
        Self::Db(err.to_string())
    }
}

impl From<redb::TransactionError> for CacheError {
    fn from(err: redb::TransactionError) -> Self {
        Self::Db(err.to_string())
    }
}

impl From<redb::TableError> for CacheError {
    fn from(err: redb::TableError) -> Self {
        Self::Db(err.to_string())
    }
}

impl From<redb::StorageError> for CacheError {
    fn from(err: redb::StorageError) -> Self {
        Self::Db(err.to_string())
    }
}

impl From<redb::CommitError> for CacheError {
    fn from(err: redb::CommitError) -> Self {
        Self::Db(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn maps_io_and_graph_errors() {
        let io_err: CacheError = io::Error::new(io::ErrorKind::PermissionDenied, "nope").into();
        assert!(matches!(io_err, CacheError::Io(_)));

        let g_err: CacheError = GraphError::NotFound("item".into()).into();
        assert!(matches!(g_err, CacheError::Graph(GraphError::NotFound(_))));
    }
}
