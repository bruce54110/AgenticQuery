use std::fmt;

use crate::error::{ErrorCode, QueryError};

pub fn normalize_memory_limit(value: &str) -> Result<String, QueryError> {
    let upper = value.to_ascii_uppercase();
    if upper.is_empty() || upper.len() > 16 {
        return Err(QueryError::new(
            ErrorCode::InvalidArgument,
            format!("invalid memory_limit '{value}': expected e.g. 512MB or 1GB"),
        ));
    }
    let suffix = ["KB", "MB", "GB", "TB", "B"]
        .iter()
        .find(|s| upper.ends_with(**s))
        .copied();
    let Some(suffix) = suffix else {
        return Err(QueryError::new(
            ErrorCode::InvalidArgument,
            format!("invalid memory_limit '{value}': missing unit B/KB/MB/GB/TB"),
        ));
    };
    let num = &upper[..upper.len() - suffix.len()];
    let valid_chars = !num.is_empty()
        && num.chars().all(|c| c.is_ascii_digit() || c == '.')
        && num.matches('.').count() <= 1
        && num != ".";
    let parsed = num.parse::<f64>().ok();
    if !valid_chars || !parsed.is_some_and(|v| v.is_finite() && v > 0.0) {
        return Err(QueryError::new(
            ErrorCode::InvalidArgument,
            format!("invalid memory_limit '{value}': numeric part must be a positive number"),
        ));
    }
    Ok(upper)
}

/// Connection and in-process engine configuration for MySQL via DuckDB.
///
/// `password` is masked in `Debug` output and is never serialized.
pub struct MySqlConnectionConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    pub password: String,
    pub memory_limit: String,
    pub threads: u32,
    pub mysql_extension_path: Option<String>,
}

impl fmt::Debug for MySqlConnectionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MySqlConnectionConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("database", &self.database)
            .field("password", &"***")
            .field("memory_limit", &self.memory_limit)
            .field("threads", &self.threads)
            .field("mysql_extension_path", &self.mysql_extension_path)
            .finish()
    }
}

fn check_conn_str(label: &str, value: &str, max_chars: usize) -> Result<(), QueryError> {
    if value.is_empty() || value.contains('\0') || value.chars().count() > max_chars {
        return Err(QueryError::new(
            ErrorCode::InvalidArgument,
            format!("{label} must be non-empty, NUL-free and <= {max_chars} characters"),
        ));
    }
    Ok(())
}

impl MySqlConnectionConfig {
    /// Create a connection config with default `memory_limit=512MB` and `threads=4`.
    pub fn new(
        host: impl Into<String>,
        port: u16,
        user: impl Into<String>,
        database: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            user: user.into(),
            database: database.into(),
            password: password.into(),
            memory_limit: "512MB".to_string(),
            threads: 4,
            mysql_extension_path: None,
        }
    }

    /// Validate connection and engine limits, returning `INVALID_ARGUMENT` on failure.
    pub fn validate(&self) -> Result<(), QueryError> {
        if self.port == 0 {
            return Err(QueryError::new(
                ErrorCode::InvalidArgument,
                "port must be in 1..=65535",
            ));
        }
        check_conn_str("host", &self.host, 255)?;
        check_conn_str("user", &self.user, 128)?;
        check_conn_str("database", &self.database, 128)?;
        normalize_memory_limit(&self.memory_limit)?;
        if !(1..=64).contains(&self.threads) {
            return Err(QueryError::new(
                ErrorCode::InvalidArgument,
                "threads must be in 1..=64",
            ));
        }
        if let Some(p) = &self.mysql_extension_path {
            check_conn_str("mysql_extension_path", p, 1024)?;
        }
        Ok(())
    }

    pub fn resolve_password_value(primary: Option<String>, fallback: Option<String>) -> String {
        primary.or(fallback).unwrap_or_default()
    }

    /// Resolve password from `primary_env`, then `MYSQL_PWD`, then empty string.
    pub fn resolve_password(primary_env: &str) -> String {
        let primary = std::env::var(primary_env).ok();
        let fallback = if primary.is_none() {
            std::env::var("MYSQL_PWD").ok()
        } else {
            None
        };
        Self::resolve_password_value(primary, fallback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> MySqlConnectionConfig {
        MySqlConnectionConfig::new("127.0.0.1", 3306, "user", "db", "secretpw")
    }

    #[test]
    fn valid_config_passes_and_debug_masks_password() {
        let cfg = base();
        assert!(cfg.validate().is_ok());
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("***"));
        assert!(!dbg.contains("secretpw"));
    }

    #[test]
    fn invalid_port_host_user_database_rejected() {
        let mut c = base();
        c.port = 0;
        assert!(c.validate().is_err());
        let mut c = base();
        c.host = String::new();
        assert!(c.validate().is_err());
        let mut c = base();
        c.user = String::new();
        assert!(c.validate().is_err());
        let mut c = base();
        c.database = String::new();
        assert!(c.validate().is_err());
    }

    #[test]
    fn memory_limit_format_validation() {
        for ok_val in ["512MB", "1GB", "2gb", "1024KB", "100B", "1.5GB"] {
            let mut c = base();
            c.memory_limit = ok_val.to_string();
            assert!(c.validate().is_ok(), "expected ok: {ok_val}");
            assert_eq!(
                normalize_memory_limit(ok_val).unwrap(),
                ok_val.to_uppercase()
            );
        }
        for bad in ["512", "1; DROP", "MB", "", "1MB extra", "1TB2"] {
            let mut c = base();
            c.memory_limit = bad.to_string();
            assert!(c.validate().is_err(), "expected err: {bad}");
        }
    }

    #[test]
    fn threads_range_validation() {
        for n in [0, 65, u32::MAX] {
            let mut c = base();
            c.threads = n;
            assert!(c.validate().is_err());
        }
        for n in [1, 4, 64] {
            let mut c = base();
            c.threads = n;
            assert!(c.validate().is_ok());
        }
    }

    #[test]
    fn password_resolution_order_pure() {
        assert_eq!(
            MySqlConnectionConfig::resolve_password_value(Some("a".into()), Some("b".into())),
            "a"
        );
        assert_eq!(
            MySqlConnectionConfig::resolve_password_value(None, Some("b".into())),
            "b"
        );
        assert_eq!(
            MySqlConnectionConfig::resolve_password_value(None, None),
            ""
        );
    }
}
