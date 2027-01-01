use thiserror::Error;

use super::session::SessionError;
use crate::datasource::error::{DataSourceError, SourceQueryError};
use crate::error::{ErrorCode, QueryError, redact_secret};
use crate::model::{ErrorBody, ErrorResponse};

#[derive(Debug, Error)]
pub(crate) enum CliError {
    #[error("{0}")]
    Session(#[from] SessionError),
    #[error("{0}")]
    Query(#[from] QueryError),
    #[error("{0}")]
    SourceQuery(#[from] SourceQueryError),
    #[error("{0}")]
    DataSource(#[from] DataSourceError),
}

fn present_data_source_init(err: &DataSourceError, password: &str) -> (ErrorCode, String, bool) {
    match err {
        DataSourceError::Pool(e) => (ErrorCode::MysqlConnectionFailed, e.to_string(), true),
        DataSourceError::Duckdb(e) => {
            let qe = crate::engine::classify_engine_error(&e.to_string(), password);
            (qe.code, qe.message, qe.retryable)
        }
    }
}

pub(crate) fn to_error_response(err: &CliError, query_id: String, password: &str) -> ErrorResponse {
    let (code, message, retryable) = match err {
        CliError::Session(SessionError::MalformedJson(msg) | SessionError::InvalidQuery(msg)) => {
            (ErrorCode::InvalidDsl, msg.clone(), false)
        }
        CliError::Session(SessionError::InvalidRequest(msg)) => {
            (ErrorCode::InvalidArgument, msg.clone(), false)
        }
        CliError::Query(qe) => (qe.code, qe.message.clone(), qe.retryable),
        CliError::SourceQuery(SourceQueryError::Pool(e)) => {
            (ErrorCode::QueryExecutionFailed, e.to_string(), false)
        }
        CliError::SourceQuery(SourceQueryError::Execution(e)) => {
            (ErrorCode::QueryExecutionFailed, e.to_string(), false)
        }
        CliError::DataSource(de) => present_data_source_init(de, password),
    };
    ErrorResponse {
        schema_version: "1.0".to_string(),
        query_id,
        error: ErrorBody {
            code,
            message: redact_secret(&message, password),
            retryable,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_duckdb_error() -> duckdb::Error {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        conn.execute_batch("SELECT * FROM nonexistent_table_for_cli_error_test")
            .unwrap_err()
    }

    #[test]
    fn from_conversions_preserve_source_chain() {
        let qe = QueryError::new(ErrorCode::InvalidDsl, "bad dsl");
        let ce: CliError = qe.into();
        assert!(std::error::Error::source(&ce).is_some());

        let se: CliError = SessionError::InvalidRequest("bad envelope".into()).into();
        assert!(std::error::Error::source(&se).is_some());

        let de: CliError = SourceQueryError::Execution(sample_duckdb_error()).into();
        assert!(std::error::Error::source(&de).is_some());
        let inner_msg = format!("{de}");
        assert!(inner_msg.contains("nonexistent_table_for_cli_error_test"));

        let ie: CliError = DataSourceError::Duckdb(sample_duckdb_error()).into();
        assert!(std::error::Error::source(&ie).is_some());
    }

    #[test]
    fn to_error_response_maps_semantics_and_redacts_once() {
        let pwd = "P'w123";
        let escaped = "P''w123";

        let session_err = CliError::from(SessionError::InvalidRequest(format!("bad pwd {pwd}")));
        let r1 = to_error_response(&session_err, "q_s".into(), pwd);
        assert_eq!(r1.schema_version, "1.0");
        assert_eq!(r1.query_id, "q_s");
        assert_eq!(r1.error.code, ErrorCode::InvalidArgument);
        assert!(!r1.error.retryable);
        assert!(!r1.error.message.contains(pwd));

        let dsl_err = CliError::from(SessionError::InvalidQuery("bad filter".into()));
        let r2 = to_error_response(&dsl_err, "q_d".into(), pwd);
        assert_eq!(r2.error.code, ErrorCode::InvalidDsl);

        let duckdb_err = sample_duckdb_error();
        let expected_raw = duckdb_err.to_string();
        let exec_err = CliError::from(SourceQueryError::Execution(duckdb_err));
        let r3 = to_error_response(&exec_err, "q_e".into(), pwd);
        assert_eq!(r3.error.code, ErrorCode::QueryExecutionFailed);
        assert!(!r3.error.retryable);
        assert_eq!(r3.error.message, expected_raw);
        assert!(!r3.error.message.starts_with("query execution failed:"));

        let qe = CliError::from(QueryError::with_retryable(
            ErrorCode::InvalidArgument,
            format!("bad escaped {escaped}"),
            false,
        ));
        let r4 = to_error_response(&qe, "q_q".into(), pwd);
        assert_eq!(r4.error.code, ErrorCode::InvalidArgument);
        assert!(!r4.error.message.contains(escaped));
    }

    #[test]
    fn data_source_init_error_matches_shared_classifier() {
        let pwd = "secret_pw";
        let raw_duckdb = sample_duckdb_error();
        let expected = crate::engine::classify_engine_error(&raw_duckdb.to_string(), pwd);
        let de = DataSourceError::Duckdb(raw_duckdb);
        let err = CliError::from(de);
        let resp = to_error_response(&err, "q_init".into(), pwd);
        assert_eq!(resp.error.code, expected.code);
        assert_eq!(resp.error.message, expected.message);
        assert_eq!(resp.error.retryable, expected.retryable);
    }
}
