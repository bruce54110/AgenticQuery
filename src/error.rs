use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
/// Stable machine-readable error codes exposed in CLI JSON output.
pub enum ErrorCode {
    InvalidDsl,
    InvalidArgument,
    MysqlExtensionUnavailable,
    MysqlConnectionFailed,
    MysqlAuthFailed,
    MysqlPermissionDenied,
    TableNotFound,
    QueryExecutionFailed,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 8] = [
        ErrorCode::InvalidDsl,
        ErrorCode::InvalidArgument,
        ErrorCode::MysqlExtensionUnavailable,
        ErrorCode::MysqlConnectionFailed,
        ErrorCode::MysqlAuthFailed,
        ErrorCode::MysqlPermissionDenied,
        ErrorCode::TableNotFound,
        ErrorCode::QueryExecutionFailed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidDsl => "INVALID_DSL",
            ErrorCode::InvalidArgument => "INVALID_ARGUMENT",
            ErrorCode::MysqlExtensionUnavailable => "MYSQL_EXTENSION_UNAVAILABLE",
            ErrorCode::MysqlConnectionFailed => "MYSQL_CONNECTION_FAILED",
            ErrorCode::MysqlAuthFailed => "MYSQL_AUTH_FAILED",
            ErrorCode::MysqlPermissionDenied => "MYSQL_PERMISSION_DENIED",
            ErrorCode::TableNotFound => "TABLE_NOT_FOUND",
            ErrorCode::QueryExecutionFailed => "QUERY_EXECUTION_FAILED",
        }
    }

    pub fn exit_code(self) -> u8 {
        match self {
            ErrorCode::InvalidDsl | ErrorCode::InvalidArgument => 2,
            _ => 1,
        }
    }
}

#[derive(Debug, Error)]
#[error("{message}")]
/// Internal and library-facing error carrying code, redacted message and retryability.
pub struct QueryError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
}

impl QueryError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        let message = message.into();
        let retryable = match code {
            ErrorCode::MysqlConnectionFailed => true,
            ErrorCode::MysqlExtensionUnavailable => looks_networkish(&message.to_lowercase()),
            _ => false,
        };
        Self {
            code,
            message,
            retryable,
        }
    }

    pub fn with_retryable(code: ErrorCode, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
        }
    }

    pub fn redacted(code: ErrorCode, raw_message: &str, password: &str) -> Self {
        let cleaned = redact_secret(raw_message, password);
        Self::new(code, cleaned)
    }

    pub fn exit_code(&self) -> u8 {
        self.code.exit_code()
    }
}

pub(crate) fn looks_networkish(lower: &str) -> bool {
    [
        "timed out",
        "timeout",
        "connection refused",
        "connection reset",
        "could not connect",
        "can't connect",
        "cannot connect",
        "network",
        "unreachable",
        "temporary failure",
        "dns",
        "http status",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// Replace literal and SQL-escaped occurrences of `password` with `***`.
pub fn redact_secret(text: &str, password: &str) -> String {
    if password.is_empty() {
        return text.to_string();
    }
    let mut out = text.replace(password, "***");
    let sql_escaped = password.replace('\'', "''");
    if sql_escaped != password {
        out = out.replace(&sql_escaped, "***");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_strings_and_exit_codes_match_contract() {
        let expected = [
            (ErrorCode::InvalidDsl, "INVALID_DSL", 2),
            (ErrorCode::InvalidArgument, "INVALID_ARGUMENT", 2),
            (
                ErrorCode::MysqlExtensionUnavailable,
                "MYSQL_EXTENSION_UNAVAILABLE",
                1,
            ),
            (
                ErrorCode::MysqlConnectionFailed,
                "MYSQL_CONNECTION_FAILED",
                1,
            ),
            (ErrorCode::MysqlAuthFailed, "MYSQL_AUTH_FAILED", 1),
            (
                ErrorCode::MysqlPermissionDenied,
                "MYSQL_PERMISSION_DENIED",
                1,
            ),
            (ErrorCode::TableNotFound, "TABLE_NOT_FOUND", 1),
            (ErrorCode::QueryExecutionFailed, "QUERY_EXECUTION_FAILED", 1),
        ];
        for (code, name, exit) in expected {
            assert_eq!(code.as_str(), name);
            assert_eq!(code.exit_code(), exit);
            let ser = serde_json::to_string(&code).unwrap();
            assert_eq!(ser, format!("\"{name}\""));
            let de: ErrorCode = serde_json::from_str(&ser).unwrap();
            assert_eq!(de, code);
        }
        assert_eq!(ErrorCode::ALL.len(), 8);
    }

    #[test]
    fn query_error_exit_and_retryable_defaults() {
        assert_eq!(QueryError::new(ErrorCode::InvalidDsl, "bad").exit_code(), 2);
        assert_eq!(
            QueryError::new(ErrorCode::InvalidArgument, "bad").exit_code(),
            2
        );
        assert_eq!(
            QueryError::new(ErrorCode::TableNotFound, "missing").exit_code(),
            1
        );
        assert!(!QueryError::new(ErrorCode::TableNotFound, "missing").retryable);
        assert!(QueryError::new(ErrorCode::MysqlConnectionFailed, "refused").retryable);
        assert!(
            QueryError::new(ErrorCode::MysqlExtensionUnavailable, "download timeout").retryable
        );
        assert!(!QueryError::new(ErrorCode::MysqlExtensionUnavailable, "not found").retryable);
        assert!(QueryError::with_retryable(ErrorCode::QueryExecutionFailed, "t", true).retryable);
    }

    #[test]
    fn password_redaction_replaces_literal_and_sql_escaped_forms() {
        let pwd = "P@ss'word#123";
        let raw =
            format!("auth failed for user host=db user=u password={pwd} doubled=P@ss''word#123");
        let cleaned = redact_secret(&raw, pwd);
        assert!(!cleaned.contains(pwd));
        assert!(!cleaned.contains("P@ss''word#123"));
        assert!(cleaned.contains("***"));
        assert_eq!(redact_secret("plain message", ""), "plain message");
        let e = QueryError::redacted(ErrorCode::MysqlAuthFailed, &raw, pwd);
        assert!(!e.message.contains(pwd));
        assert_eq!(e.code, ErrorCode::MysqlAuthFailed);
    }
}
