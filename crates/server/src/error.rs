//! Errors as HTTP responses.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use selah_protocol::ApiError;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// A status and a message for the person using selah.
    Client(StatusCode, String),
    /// Logged; the client is told only that something failed.
    Internal(anyhow::Error),
}

impl Error {
    pub fn not_found() -> Self {
        Self::Client(StatusCode::NOT_FOUND, "There is nothing here.".into())
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::Client(StatusCode::BAD_REQUEST, message.into())
    }

    pub fn unauthorized() -> Self {
        Self::Client(StatusCode::UNAUTHORIZED, "Sign in first.".into())
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::Client(StatusCode::BAD_GATEWAY, message.into())
    }
}

impl<E: Into<anyhow::Error>> From<E> for Error {
    fn from(error: E) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, error) = match self {
            Self::Client(status, message) => (status, message),
            Self::Internal(error) => {
                tracing::error!("{error:#}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong; the server's log says what.".into(),
                )
            }
        };
        (status, Json(ApiError { error })).into_response()
    }
}
