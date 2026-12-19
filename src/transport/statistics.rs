use crate::{
    application, domain::error::Error, domain::error::Result, domain::statistics::StatisticsQuery,
    state::App,
};
use axum::{
    Json,
    body::Body,
    extract::{Path, RawQuery, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

fn error_message(code: &str) -> &str {
    match code {
        "AUTH_REQUIRED" => "Authentication is required",
        "TOKEN_EXPIRED" => "Access token is expired",
        "SESSION_REVOKED" => "Session is revoked",
        "PERMISSION_DENIED" => "Permission denied",
        "ACCOUNT_FROZEN" => "Account is frozen",
        "COMPANY_RESTRICTED" => "Company is restricted",
        "COMPANY_ACCESS_DENIED" => "Company access denied",
        "SUPPORT_GRANT_EXPIRED" => "Support grant is expired",
        "SUPPORT_GRANT_REVOKED" => "Support grant is revoked",
        "RESOURCE_NOT_FOUND" => "Resource not found",
        "SNAPSHOT_EXPIRED" => "Statistics snapshot is expired",
        "CURSOR_INVALID" => "Cursor is invalid or expired",
        "SNAPSHOT_TOO_LARGE" => "Statistics snapshot is too large",
        "EXPORT_LIMIT_EXCEEDED" => "Statistics export exceeds the allowed size",
        "STATISTICS_SOURCE_UNAVAILABLE" => "Statistics source is temporarily unavailable",
        "FILTER_INVALID" => "Request filter is invalid",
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

fn json_response(value: Value) -> Response {
    let mut response = (StatusCode::OK, Json(value)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn render_json(result: Result<Value>) -> Response {
    match result {
        Ok(value) => json_response(value),
        Err(error) => flat_error(&error),
    }
}

pub(crate) async fn catalog(State(app): State<App>, headers: HeaderMap) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::statistics::fetch_catalog(app, context).await
    }
    .await;
    render_json(result)
}

pub(crate) async fn snapshot_create(
    State(app): State<App>,
    headers: HeaderMap,
    data: std::result::Result<Json<StatisticsQuery>, JsonRejection>,
) -> Response {
    let parsed: Result<StatisticsQuery> = data
        .map(|Json(value)| value)
        .map_err(|_| Error::new(422, "VALIDATION_ERROR").details(json!({"invalid_fields": []})));
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::statistics::snapshot(app, context, parsed).await
    }
    .await;
    render_json(result)
}

pub(crate) async fn snapshot_details(
    State(app): State<App>,
    Path(snapshot): Path<String>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::statistics::snapshot_details(app, snapshot, context, query).await
    }
    .await;
    render_json(result)
}

pub(crate) async fn snapshot_export(
    State(app): State<App>,
    Path(snapshot): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let context = crate::transport::http::context(&app, &headers)?;
        application::statistics::snapshot_export(app, snapshot, context).await
    }
    .await;
    match result {
        Ok(bytes) => {
            let size = bytes.len();
            let mut response = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, XLSX_MIME)
                .header(
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"statistics.xlsx\"",
                )
                .header(header::CONTENT_LENGTH, size.to_string())
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| Error::internal().into_response());
            if response.status() == StatusCode::INTERNAL_SERVER_ERROR {
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            }
            response
        }
        Err(error) => flat_error(&error),
    }
}
