//! Error type shared by every `fw-release-protocol` module.

/// Crate-wide result alias.
pub type Result<T> = std::result::Result<T, FwReleaseError>;

/// All failures surfaced by the release protocol tool.
#[derive(Debug, thiserror::Error)]
pub enum FwReleaseError {
    /// A domain value failed validation.
    #[error("{0}")]
    Validation(String),
    /// The portable configuration is missing or invalid.
    #[error("{0}")]
    Config(String),
    /// `fw-app.json` is missing or malformed.
    #[error("{0}")]
    Manifest(String),
    /// A store catalog document is malformed.
    #[error("{0}")]
    Catalog(String),
    /// Store package construction failed.
    #[error("{0}")]
    Package(String),
    /// Offline store package verification failed.
    #[error("{0}")]
    Verification(String),
    /// A delegated `eucli-run` / `eucli-release` subprocess failed.
    #[error("{0}")]
    Runner(String),
    /// The portable config cannot be placed next to the executable.
    #[error("cannot determine executable directory for portable config")]
    ExeDirNotFound,
    /// A filesystem failure with human-readable operation context.
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
}

impl FwReleaseError {
    /// Wrap an I/O failure with the operation that produced it.
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}
