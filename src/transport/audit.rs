use crate::{
    application::{self, Outcome},
    domain::error::{Error, Result},
    state::App,
    transport::http,
};
use axum::{
    Json,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

fn message(code: &str) -> &'static str {
    match code {
        "INVALID_PAGINATION_CURSOR" => "Cursor is invalid or expired",
        "VALIDATION_ERROR" => "Request validation failed",
        "PERMISSION_DENIED" => "Permission denied",
        "ACCOUNT_FROZEN" => "Account is frozen",
        "RESOURCE_NOT_FOUND" => "Resource not found",
        "AUTH_REQUIRED" | "TOKEN_EXPIRED" | "SESSION_REVOKED" => "Authentication required",
        _ => "Request failed",
    }
}

fn render(result: Result<Outcome>, headers: &HeaderMap) -> Response {
    match result {
        Ok(outcome) => {
            let mut response = outcome.render(headers);
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(error) => render_error(&error),
    }
}

fn render_error(error: &Error) -> Response {
    let status =
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut body = json!({
        "error": error.code,
        "error_code": error.code,
        "message": message(error.code),
    });
    if let Some(fields) = error
        .details
        .get("invalid_fields")
        .and_then(Value::as_array)
    {
        body["invalid_fields"] = Value::Array(fields.clone());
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

pub(crate) async fn events(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = match http::context(&app, &headers) {
        Ok(context) => application::audit::events(app, company, context, query).await,
        Err(error) => Err(error),
    };
    render(result, &headers)
}

pub(crate) async fn details(
    State(app): State<App>,
    Path((company, event)): Path<(String, String)>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = match http::context(&app, &headers) {
        Ok(context) => application::audit::details(app, (company, event), context, query).await,
        Err(error) => Err(error),
    };
    render(result, &headers)
}

pub(crate) async fn filter_options(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = match http::context(&app, &headers) {
        Ok(context) => application::audit::filter_options(app, company, context, query).await,
        Err(error) => Err(error),
    };
    render(result, &headers)
}
