use crate::{
    application::{self, Outcome},
    domain::error::{Error, Result},
    state::App,
};
use axum::{
    Json,
    extract::{Path, RawQuery, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;
use serde_json::json;

fn error_message(code: &str) -> &str {
    match code {
        "AUTH_REQUIRED" => "Authentication is required",
        "TOKEN_EXPIRED" => "Access token is expired",
        "SESSION_REVOKED" => "Session is revoked",
        "PERMISSION_DENIED" => "Permission denied",
        "COMPANY_ACCESS_DENIED" => "Company access denied",
        "COMPANY_RESTRICTED" => "Company is restricted",
        "ACCOUNT_FROZEN" => "Account is frozen",
        "PRIVILEGE_ESCALATION" => "Cannot grant permissions you do not possess",
        "SELF_MODIFICATION_FORBIDDEN" => "Self modification is forbidden",
        "USER_NOT_FOUND" => "User not found",
        "COMPANY_NOT_FOUND" => "Company not found",
        "SUPPORT_GRANT_NOT_FOUND" => "Support grant not found",
        "ALREADY_IN_COMPANY" => "User is already in company",
        "STATE_CONFLICT" => "Request conflicts with current state",
        "SUPPORT_GRANT_ALREADY_EXISTS" => "Active support grant already exists",
        "EMPLOYEE_LIMIT_REACHED" => "Employee limit reached",
        "VALIDATION_ERROR" => "Request validation failed",
        "FILTER_INVALID" => "Filter is invalid",
        "INVALID_PAGINATION_CURSOR" => "Cursor is invalid or expired",
        "IDEMPOTENCY_KEY_PAYLOAD_MISMATCH" => "Idempotency key payload mismatch",
        "IDEMPOTENCY_REQUEST_IN_PROGRESS" => "Idempotency request is in progress",
        "IDEMPOTENCY_OUTCOME_UNKNOWN" => "Idempotency outcome is unknown",
        "RATE_LIMITED" => "Rate limit exceeded",
        "RESOURCE_LOCKED" => "Resource is locked",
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

pub(crate) fn render_flat(result: Result<Outcome>, headers: &HeaderMap) -> Response {
    match result {
        Ok(outcome) => outcome.render(headers),
        Err(error) => flat_error(&error),
    }
}

fn parse_body<T: DeserializeOwned>(data: std::result::Result<Json<T>, JsonRejection>) -> Result<T> {
    data.map(|Json(value)| value).map_err(|_| {
        Error::new(422, "VALIDATION_ERROR").details(json!({"invalid_fields": ["body"]}))
    })
}

fn context(app: &App, headers: &HeaderMap) -> Result<application::RequestContext> {
    crate::transport::http::context(app, headers)
}

pub(crate) async fn companies_dashboard(State(app): State<App>, headers: HeaderMap) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::companies::dashboard(app, ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn companies_create(
    State(app): State<App>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::companies::CreateCompanyRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::companies::create(app, ctx, parse_body(data)).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn companies_update(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::companies::UpdateCompanyRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::companies::update(app, company, ctx, parse_body(data)).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn companies_freeze(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::companies::FreezeCompanyRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::companies::freeze(app, company, ctx, parse_body(data)).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn companies_unfreeze(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::companies::unfreeze(app, company, ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_list(
    State(app): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::users::list_users(app, ctx, query).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_create(
    State(app): State<App>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::users::CreateGlobalUserRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::users::create_user(app, ctx, parse_body(data)).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_detail(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::users::user_detail(app, user, ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_update(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::users::UpdateGlobalUserRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::users::update_user(app, user, ctx, parse_body(data)).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_resend_credentials(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::users::resend_credentials(app, user, ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_freeze(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::users::FreezeAccountRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::users::freeze_user(app, user, ctx, parse_body(data)).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_unfreeze(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::users::unfreeze_user(app, user, ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn users_history(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::history::vendor_history(app, user, ctx, query).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_membership_create(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::memberships::CreateGlobalMembershipRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::vendor_create_membership(
            app,
            user,
            ctx,
            parse_body(data),
        )
        .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_membership_update(
    State(app): State<App>,
    Path((user, company)): Path<(String, String)>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::memberships::UpdateCompanyMemberRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::vendor_update_membership(
            app,
            (user, company),
            ctx,
            parse_body(data),
        )
        .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_membership_transfer(
    State(app): State<App>,
    Path((user, company)): Path<(String, String)>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::memberships::TransferMembershipRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::vendor_transfer_membership(
            app,
            (user, company),
            ctx,
            parse_body(data),
        )
        .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_membership_suspend(
    State(app): State<App>,
    Path((user, company)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::vendor_suspend_membership(app, (user, company), ctx)
            .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_membership_resume(
    State(app): State<App>,
    Path((user, company)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::vendor_resume_membership(app, (user, company), ctx)
            .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_membership_delete(
    State(app): State<App>,
    Path((user, company)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::vendor_delete_membership(app, (user, company), ctx)
            .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_support_grant_create(
    State(app): State<App>,
    Path(user): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::grants::CreateSupportGrantRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::grants::create_support_grant(app, user, ctx, parse_body(data))
            .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_support_grant_update(
    State(app): State<App>,
    Path((user, grant)): Path<(String, String)>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::grants::UpdateSupportGrantRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::grants::update_support_grant(
            app,
            (user, grant),
            ctx,
            parse_body(data),
        )
        .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn vendor_support_grant_revoke(
    State(app): State<App>,
    Path((user, grant)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::grants::revoke_support_grant(app, (user, grant), ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_users_list(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::company_users(app, company, ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_member_create(
    State(app): State<App>,
    Path(company): Path<String>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::memberships::CreateCompanyMemberRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::company_create_member(
            app,
            company,
            ctx,
            parse_body(data),
        )
        .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_member_update(
    State(app): State<App>,
    Path((company, user)): Path<(String, String)>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::memberships::UpdateCompanyMemberRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::company_update_member(
            app,
            (company, user),
            ctx,
            parse_body(data),
        )
        .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_member_transfer(
    State(app): State<App>,
    Path((company, user)): Path<(String, String)>,
    headers: HeaderMap,
    data: std::result::Result<
        Json<application::management::memberships::TransferMembershipRequest>,
        JsonRejection,
    >,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::company_transfer_member(
            app,
            (company, user),
            ctx,
            parse_body(data),
        )
        .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_member_suspend(
    State(app): State<App>,
    Path((company, user)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::company_suspend_member(app, (company, user), ctx)
            .await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_member_resume(
    State(app): State<App>,
    Path((company, user)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::company_resume_member(app, (company, user), ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_member_delete(
    State(app): State<App>,
    Path((company, user)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::memberships::company_delete_member(app, (company, user), ctx).await
    }
    .await;
    render_flat(result, &headers)
}

pub(crate) async fn company_member_history(
    State(app): State<App>,
    Path((company, user)): Path<(String, String)>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let result = async {
        let ctx = context(&app, &headers)?;
        application::management::history::company_history(app, (company, user), ctx, query).await
    }
    .await;
    render_flat(result, &headers)
}
