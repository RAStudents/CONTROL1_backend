use crate::{
    application::{self, Outcome},
    domain::error::{Error, Result},
    state::App,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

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
        "DUPLICATE_LOCATION" => "Location already exists",
        "DUPLICATE_DEVICE" => "Device already exists",
        "LOCATION_NOT_EMPTY" => "Location is not empty",
        "DEVICE_IN_USE" => "Device is in use",
        "IDEMPOTENCY_KEY_PAYLOAD_MISMATCH" => "Idempotency key payload mismatch",
        "IDEMPOTENCY_REQUEST_IN_PROGRESS" => "Idempotency request is in progress",
        "REQUEST_INVALID" => "Request is invalid",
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

fn body_value(data: std::result::Result<Json<Value>, JsonRejection>) -> Result<Value> {
    data.map(|Json(value)| value).map_err(|_| {
        Error::new(422, "VALIDATION_ERROR").details(json!({"invalid_fields": ["body"]}))
    })
}

pub(crate) async fn overview(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::devices::overview(app, company, context).await
    }
    .await;
    render(result, &headers)
}

pub(crate) async fn create_location(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<Json<Value>, JsonRejection>,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::devices::create_location(app, company, context, body_value(data)).await
    }
    .await;
    render(result, &headers)
}

pub(crate) async fn update_location(
    State(app): State<App>,
    Path((company, location)): Path<(String, String)>,
    headers: HeaderMap,
    data: std::result::Result<Json<Value>, JsonRejection>,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::devices::update_location(app, (company, location), context, body_value(data))
            .await
    }
    .await;
    render(result, &headers)
}

pub(crate) async fn delete_location(
    State(app): State<App>,
    Path((company, location)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::devices::delete_location(app, (company, location), context).await
    }
    .await;
    render(result, &headers)
}

pub(crate) async fn create_device(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<Json<Value>, JsonRejection>,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::devices::create_device(app, company, context, body_value(data)).await
    }
    .await;
    render(result, &headers)
}

pub(crate) async fn update_device(
    State(app): State<App>,
    Path((company, device)): Path<(String, String)>,
    headers: HeaderMap,
    data: std::result::Result<Json<Value>, JsonRejection>,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::devices::update_device(app, (company, device), context, body_value(data)).await
    }
    .await;
    render(result, &headers)
}

pub(crate) async fn delete_device(
    State(app): State<App>,
    Path((company, device)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::devices::delete_device(app, (company, device), context).await
    }
    .await;
    render(result, &headers)
}
