/// An error carrying an npm-compatible code such as `E404` or `ERESOLVE`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct CodeError {
    pub code: &'static str,
    pub message: String,
}

impl CodeError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        CodeError { code, message: message.into() }
    }
}

#[doc(hidden)]
pub fn bail_code(code: &'static str, message: String) -> CodeError {
    CodeError { code, message }
}

/// `bail!` with an npm error code.
#[macro_export]
macro_rules! fail {
    ($code:literal, $($arg:tt)*) => {
        return Err($crate::bail_code($code, format!($($arg)*)).into())
    };
}
