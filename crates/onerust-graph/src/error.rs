use std::time::Duration;
use http::StatusCode;
use serde::Deserialize;
use thiserror::Error;

/// Structured error body returned by Microsoft Graph API.
#[derive(Debug, Deserialize)]
struct GraphErrorEnvelope {
    error: Option<GraphErrorBody>,
}

#[derive(Debug, Deserialize)]
struct GraphErrorBody {
    code: Option<String>,
    message: Option<String>,
}

/// Typed domain errors for Microsoft Graph API and OAuth2 operations.
#[derive(Debug, Error)]
pub enum GraphError {
    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("item not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("resource modified: {0}")]
    ResourceModified(String),

    #[error("throttled by server (retry_after={retry_after:?}): {message}")]
    Throttled {
        retry_after: Option<Duration>,
        message: String,
    },

    #[error("offline or transport error: {0}")]
    Offline(String),

    #[error("server error HTTP {status} ({code}): {message}")]
    ServerError {
        status: u16,
        code: String,
        message: String,
    },

    #[error("client error HTTP {status} ({code}): {message}")]
    ClientError {
        status: u16,
        code: String,
        message: String,
    },

    #[error("invalid response payload: {0}")]
    InvalidPayload(String),

    #[error("authentication error: {0}")]
    Auth(String),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

impl GraphError {
    /// Parses an HTTP error status and optional Graph JSON body into a `GraphError`.
    pub fn from_http(
        status: StatusCode,
        body: &str,
        retry_after: Option<Duration>,
    ) -> Self {
        let (code, message) = parse_graph_error_body(body);
        let code_lower = code.to_ascii_lowercase();
        let msg_lower = message.to_ascii_lowercase();

        if status == StatusCode::UNAUTHORIZED {
            return Self::Unauthorized(format!("{code}: {message}"));
        }
        if status == StatusCode::NOT_FOUND {
            return Self::NotFound(format!("{code}: {message}"));
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
            return Self::Throttled {
                retry_after,
                message: format!("HTTP {} - {code}: {message}", status.as_u16()),
            };
        }
        if code_lower.contains("resourcemodified") || msg_lower.contains("resourcemodified") {
            return Self::ResourceModified(format!("{code}: {message}"));
        }
        if status == StatusCode::CONFLICT || status == StatusCode::PRECONDITION_FAILED {
            return Self::Conflict(format!("{code}: {message}"));
        }
        if status.is_server_error() {
            return Self::ServerError {
                status: status.as_u16(),
                code,
                message,
            };
        }
        Self::ClientError {
            status: status.as_u16(),
            code,
            message,
        }
    }

    /// Maps transport errors from `reqwest` into `GraphError::Offline`.
    pub fn from_reqwest(err: reqwest::Error) -> Self {
        Self::Offline(err.to_string())
    }

    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Offline(_))
    }

    pub fn is_retryable_server(&self) -> bool {
        matches!(self, Self::ServerError { .. } | Self::Throttled { .. })
    }
}

fn parse_graph_error_body(body: &str) -> (String, String) {
    if let Ok(parsed) = serde_json::from_str::<GraphErrorEnvelope>(body)
        && let Some(err) = parsed.error
    {
        return (
            err.code.unwrap_or_else(|| "unknownError".to_string()),
            err.message.unwrap_or_default(),
        );
    }
    let snippet = body.chars().take(256).collect::<String>();
    ("httpError".to_string(), snippet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_http_statuses_deterministically() {
        let body_401 = r#"{"error":{"code":"InvalidAuthenticationToken","message":"expired"}}"#;
        assert!(matches!(
            GraphError::from_http(StatusCode::UNAUTHORIZED, body_401, None),
            GraphError::Unauthorized(_)
        ));

        let body_404 = r#"{"error":{"code":"itemNotFound","message":"missing"}}"#;
        assert!(matches!(
            GraphError::from_http(StatusCode::NOT_FOUND, body_404, None),
            GraphError::NotFound(_)
        ));

        let body_409 = r#"{"error":{"code":"nameAlreadyExists","message":"exists"}}"#;
        assert!(matches!(
            GraphError::from_http(StatusCode::CONFLICT, body_409, None),
            GraphError::Conflict(_)
        ));

        let body_mod = r#"{"error":{"code":"resourceModified","message":"etag mismatch"}}"#;
        assert!(matches!(
            GraphError::from_http(StatusCode::PRECONDITION_FAILED, body_mod, None),
            GraphError::ResourceModified(_)
        ));

        let err_429 = GraphError::from_http(
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"code":"activityLimitReached","message":"slow down"}}"#,
            Some(Duration::from_secs(7)),
        );
        assert!(matches!(
            err_429,
            GraphError::Throttled {
                retry_after: Some(d),
                ..
            } if d == Duration::from_secs(7)
        ));

        assert!(matches!(
            GraphError::from_http(StatusCode::INTERNAL_SERVER_ERROR, "oops", None),
            GraphError::ServerError { status: 500, .. }
        ));
    }
}
