use crate::{
    application::{self, Outcome},
    domain::error::{Error, Result},
    state::App,
};
use axum::{
    Json,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

fn render(result: Result<Outcome>, headers: &HeaderMap) -> Response {
    match result {
        Ok(outcome) => outcome.render(headers),
        Err(error) => flat_error(&error),
    }
}

fn error_message(code: &str) -> &str {
    match code {
        "AUTH_REQUIRED" => "Authentication is required",
        "TOKEN_EXPIRED" => "Access token is expired",
        "SESSION_REVOKED" => "Session is revoked",
        "PERMISSION_DENIED" => "Permission denied",
        "ACCOUNT_FROZEN" => "Account is frozen",
        "COMPANY_RESTRICTED" => "Company is restricted",
        "COMPANY_ACCESS_DENIED" => "Company access denied",
        "RESOURCE_NOT_FOUND" => "Resource not found",
        "VALIDATION_ERROR" => "Request validation failed",
        _ => code,
    }
}

fn flat_error(error: &Error) -> Response {
    let status =
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let invalid_fields = error
        .details
        .get("invalid_fields")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let mut body = json!({
        "error": error.code,
        "error_code": error.code,
        "message": error_message(error.code),
        "invalid_fields": invalid_fields,
    });
    if let Some(restriction) = error.details.get("restriction") {
        body["restriction"] = restriction.clone();
    }
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if status == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

pub(crate) async fn monitoring(
    State(app): State<App>,
    Path((company, device)): Path<(String, String)>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::monitoring::monitoring(app, company, device, query, context).await
    }
    .await;
    render(result, &headers)
}

#[cfg(test)]
mod tests {
    use super::flat_error;
    use crate::domain::error::Error;
    use axum::{body::to_bytes, http::StatusCode};
    use serde_json::json;

    #[tokio::test]
    async fn flat_errors_include_both_codes_fields_and_restriction() {
        let error = Error::new(422, "VALIDATION_ERROR")
            .details(json!({"invalid_fields": ["window_minutes"]}));
        let response = flat_error(&error);
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"], json!("VALIDATION_ERROR"));
        assert_eq!(value["error_code"], json!("VALIDATION_ERROR"));
        assert_eq!(value["invalid_fields"], json!(["window_minutes"]));
        assert!(value["message"].is_string());

        let restricted = Error::new(403, "COMPANY_RESTRICTED")
            .details(json!({"restriction": {"type": "MAINTENANCE"}}));
        let response = flat_error(&restricted);
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"], json!("COMPANY_RESTRICTED"));
        assert_eq!(value["restriction"]["type"], json!("MAINTENANCE"));
    }

    #[tokio::test]
    async fn flat_auth_error_keeps_bearer_challenge() {
        let response = flat_error(&Error::new(401, "AUTH_REQUIRED"));
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
    }
}
