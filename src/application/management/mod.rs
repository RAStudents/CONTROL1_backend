pub(crate) mod companies;
pub(crate) mod grants;
pub(crate) mod history;
pub(crate) mod memberships;
pub(crate) mod users;

use crate::application::access::{self as auth, Access, AccessLock, Account};
use crate::application::{Outcome, ReplayStatus, RequestContext};
use crate::domain::access::{GLOBAL, Identity, TENANT};
use crate::domain::error::{Error, Result};
use crate::domain::management::{
    GLOBAL_USERS_MANAGE, company_status, has_dashboard_permission, has_global_permission,
    remaining_ttl_sec, restriction_json, support_grant_status,
};
use crate::infrastructure::queries::management as queries;
use crate::infrastructure::support as api;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct UserRow {
    pub(crate) id: Uuid,
    pub(crate) email: String,
    pub(crate) frozen: bool,
    pub(crate) admin_note: Option<String>,
    pub(crate) global_permissions: Vec<String>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) last_login_at: Option<DateTime<Utc>>,
    pub(crate) restriction_type: Option<String>,
    pub(crate) restriction_reason: Option<String>,
    pub(crate) restricted_at: Option<DateTime<Utc>>,
    pub(crate) restriction_until_at: Option<DateTime<Utc>>,
    pub(crate) support_contact: Option<String>,
}

impl UserRow {
    pub(crate) fn restriction_value(&self) -> Value {
        restriction_json(
            self.restriction_type.as_deref().unwrap_or("OTHER"),
            self.restriction_reason.as_deref(),
            self.restricted_at,
            self.restriction_until_at,
            self.support_contact.as_deref(),
        )
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct CompanyRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) business_timezone: String,
    pub(crate) max_employees: i32,
    pub(crate) expires_at: Option<NaiveDate>,
    pub(crate) restriction: Option<String>,
    pub(crate) restriction_details: Option<Value>,
    pub(crate) vendor_permissions: Vec<String>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct CardRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) business_timezone: String,
    pub(crate) max_employees: i32,
    pub(crate) expires_at: Option<NaiveDate>,
    pub(crate) restriction: Option<String>,
    pub(crate) restriction_details: Option<Value>,
    pub(crate) local_today: NaiveDate,
    pub(crate) active_employees_count: i32,
    pub(crate) error_count: i32,
    pub(crate) warning_count: i32,
    pub(crate) unknown_count: i32,
    pub(crate) online_ok_count: i32,
}

pub(crate) fn card_json(card: &CardRow) -> Value {
    json!({
        "id": card.id,
        "name": card.name,
        "business_timezone": card.business_timezone,
        "status": company_status(card.restriction.as_deref()),
        "restriction": crate::domain::management::company_restriction_json(
            card.restriction.as_deref(),
            card.restriction_details.as_ref()
        ),
        "is_billing_expired": crate::domain::management::is_expired(
            card.expires_at,
            card.local_today
        ),
        "expires_at": card.expires_at,
        "active_employees_count": card.active_employees_count,
        "max_employees": card.max_employees,
        "devices_summary": {
            "error_count": card.error_count,
            "warning_count": card.warning_count,
            "unknown_count": card.unknown_count,
            "online_ok_count": card.online_ok_count,
        },
    })
}

#[derive(sqlx::FromRow)]
pub(crate) struct MembershipRow {
    pub(crate) full_name: String,
    pub(crate) position: Option<String>,
    pub(crate) manual_state: String,
    pub(crate) expires_at: Option<NaiveDate>,
    pub(crate) permissions: Vec<String>,
    pub(crate) role: Option<String>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct MemberListRow {
    pub(crate) user_id: Uuid,
    pub(crate) email: String,
    pub(crate) frozen: bool,
    pub(crate) last_login_at: Option<DateTime<Utc>>,
    pub(crate) global_permissions: Vec<String>,
    pub(crate) full_name: String,
    pub(crate) position: Option<String>,
    pub(crate) manual_state: String,
    pub(crate) expires_at: Option<NaiveDate>,
    pub(crate) permissions: Vec<String>,
    pub(crate) role: Option<String>,
    pub(crate) role_permissions: Vec<String>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct ActiveGrantListRow {
    pub(crate) grant_id: Uuid,
    pub(crate) user_id: Uuid,
    pub(crate) email: String,
    pub(crate) mode: String,
    pub(crate) support_permissions: Vec<String>,
    pub(crate) ticket_reference: Option<String>,
    pub(crate) allow_billing_override: bool,
    pub(crate) granted_by_user_id: Uuid,
    pub(crate) granted_by_email: Option<String>,
    pub(crate) granted_at: DateTime<Utc>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow, Clone)]
pub(crate) struct GrantDetailsRow {
    pub(crate) support_permissions: Vec<String>,
    pub(crate) allow_billing_override: bool,
}

#[derive(sqlx::FromRow)]
pub(crate) struct GrantByIdRow {
    pub(crate) grant_id: Uuid,
    pub(crate) company_id: Uuid,
    pub(crate) company_name: String,
    pub(crate) mode: String,
    pub(crate) support_permissions: Vec<String>,
    pub(crate) ticket_reference: Option<String>,
    pub(crate) allow_billing_override: bool,
    pub(crate) granted_by_user_id: Uuid,
    pub(crate) granted_at: DateTime<Utc>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
    pub(crate) revoked_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct UserListRow {
    pub(crate) id: Uuid,
    pub(crate) email: String,
    pub(crate) frozen: bool,
    pub(crate) last_login_at: Option<DateTime<Utc>>,
    pub(crate) global_permissions: Vec<String>,
    pub(crate) admin_note: Option<String>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) membership_count: i32,
    pub(crate) company_names: Value,
    pub(crate) has_active_support_grant: bool,
}

#[derive(sqlx::FromRow)]
pub(crate) struct UserMembershipRow {
    pub(crate) company_id: Uuid,
    pub(crate) company_name: String,
    pub(crate) business_timezone: String,
    pub(crate) max_employees: i32,
    pub(crate) restriction: Option<String>,
    pub(crate) company_expires_at: Option<NaiveDate>,
    pub(crate) full_name: String,
    pub(crate) position: Option<String>,
    pub(crate) manual_state: String,
    pub(crate) expires_at: Option<NaiveDate>,
    pub(crate) permissions: Vec<String>,
    pub(crate) role_permissions: Vec<String>,
    pub(crate) is_expired: bool,
    pub(crate) active_employees_count: i32,
}

#[derive(sqlx::FromRow)]
pub(crate) struct UserGrantRow {
    pub(crate) grant_id: Uuid,
    pub(crate) company_id: Uuid,
    pub(crate) company_name: String,
    pub(crate) mode: String,
    pub(crate) support_permissions: Vec<String>,
    pub(crate) ticket_reference: Option<String>,
    pub(crate) allow_billing_override: bool,
    pub(crate) granted_by_user_id: Uuid,
    pub(crate) granted_at: DateTime<Utc>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
    pub(crate) revoked_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct HistoryRow {
    pub(crate) id: i64,
    pub(crate) occurred_at: DateTime<Utc>,
    pub(crate) action: String,
    pub(crate) actor_user_id: Option<Uuid>,
    pub(crate) actor_email: Option<String>,
    pub(crate) company_id: Option<Uuid>,
    pub(crate) company_name: Option<String>,
    pub(crate) target_user_id: Uuid,
    pub(crate) summary: String,
    pub(crate) changed_fields: Value,
}

pub(crate) fn validation_error(fields: &[&str]) -> Error {
    Error::new(422, "VALIDATION_ERROR").details(json!({"invalid_fields": fields}))
}

pub(crate) fn permission_denied() -> Error {
    Error::new(403, "PERMISSION_DENIED")
}

pub(crate) fn user_not_found() -> Error {
    Error::new(404, "USER_NOT_FOUND")
}

pub(crate) fn company_not_found() -> Error {
    Error::new(404, "COMPANY_NOT_FOUND")
}

pub(crate) fn grant_not_found() -> Error {
    Error::new(404, "SUPPORT_GRANT_NOT_FOUND")
}

pub(crate) fn state_conflict() -> Error {
    Error::new(409, "STATE_CONFLICT")
}

pub(crate) fn privilege_escalation() -> Error {
    Error::new(403, "PRIVILEGE_ESCALATION")
}

pub(crate) fn self_modification_forbidden() -> Error {
    Error::new(403, "SELF_MODIFICATION_FORBIDDEN")
}

pub(crate) fn account_frozen_target(user: &UserRow) -> Error {
    Error::new(409, "ACCOUNT_FROZEN").details(json!({"restriction": user.restriction_value()}))
}

pub(crate) fn parse_company_path(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| company_not_found())
}

pub(crate) fn parse_user_path(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| user_not_found())
}

pub(crate) fn parse_grant_path(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| grant_not_found())
}

pub(crate) fn parse_company_id(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| validation_error(&["company_id"]))
}

pub(crate) fn parse_expires_at(raw: &str) -> Option<NaiveDate> {
    crate::domain::management::parse_local_date(raw.trim())
}

pub(crate) async fn authenticated_account(
    conn: &mut PgConnection,
    who: &Identity,
) -> Result<Account> {
    auth::account(conn, who, AccessLock::Unlocked).await
}

pub(crate) fn require_global_admin(account: &Account) -> Result<()> {
    if account.has_global_permission(GLOBAL_USERS_MANAGE) {
        Ok(())
    } else {
        Err(permission_denied())
    }
}

pub(crate) async fn company_access(
    conn: &mut PgConnection,
    who: &Identity,
    company: Uuid,
    permissions: &[crate::domain::access::TenantPermission],
) -> Result<Access> {
    let access = auth::access(conn, who, company, AccessLock::Unlocked).await?;
    access.require(permissions)?;
    Ok(access)
}

pub(crate) async fn fetch_now(conn: &mut PgConnection) -> Result<DateTime<Utc>> {
    Ok(sqlx::query_scalar(queries::MANAGEMENT_CLOCK)
        .fetch_one(conn)
        .await?)
}

pub(crate) async fn lock_company(conn: &mut PgConnection, company: Uuid) -> Result<CompanyRow> {
    sqlx::query_as(queries::COMPANY_SELECT_FOR_UPDATE)
        .bind(company)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(company_not_found)
}

pub(crate) async fn read_company(conn: &mut PgConnection, company: Uuid) -> Result<CompanyRow> {
    sqlx::query_as(queries::COMPANY_SELECT_BY_ID)
        .bind(company)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(company_not_found)
}

pub(crate) async fn card_by_id(conn: &mut PgConnection, company: Uuid) -> Result<CardRow> {
    sqlx::query_as(queries::COMPANY_CARD_BY_ID)
        .bind(company)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(company_not_found)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MembershipActivation {
    NewlyActive,
    Unchanged,
}

pub(crate) async fn ensure_employee_capacity(
    conn: &mut PgConnection,
    company: &CompanyRow,
    today: NaiveDate,
    activation: MembershipActivation,
) -> Result<()> {
    if matches!(activation, MembershipActivation::NewlyActive) {
        let count: i32 = sqlx::query_scalar(queries::MEMBERSHIP_ACTIVE_COUNT)
            .bind(company.id)
            .bind(today)
            .fetch_one(&mut *conn)
            .await?;
        if count >= company.max_employees {
            return Err(Error::new(409, "EMPLOYEE_LIMIT_REACHED"));
        }
    }
    Ok(())
}

pub(crate) fn idempotency_key(context: &RequestContext) -> Result<String> {
    context
        .idempotency_key
        .as_deref()
        .and_then(|value| Uuid::parse_str(value).ok())
        .map(|value| value.to_string())
        .ok_or_else(|| validation_error(&["idempotency_key"]))
}

#[derive(Clone, Copy)]
pub(crate) struct IdempotencyKey<'a> {
    user: Uuid,
    scope: &'a str,
    endpoint: &'a str,
    key: &'a str,
}

impl<'a> IdempotencyKey<'a> {
    pub(crate) fn new(user: Uuid, scope: &'a str, endpoint: &'a str, key: &'a str) -> Self {
        Self {
            user,
            scope,
            endpoint,
            key,
        }
    }
}

pub(crate) async fn lock_idempotency(
    conn: &mut PgConnection,
    idempotency: &IdempotencyKey<'_>,
) -> Result<()> {
    let lock = format!(
        "management:{}:{}:{}:{}",
        idempotency.user, idempotency.scope, idempotency.endpoint, idempotency.key
    );
    let acquired: bool = sqlx::query_scalar(queries::IDEMPOTENCY_TRY_LOCK)
        .bind(lock)
        .fetch_one(&mut *conn)
        .await?;
    if acquired {
        Ok(())
    } else {
        Err(Error::new(409, "IDEMPOTENCY_REQUEST_IN_PROGRESS"))
    }
}

pub(crate) async fn pair_or_global_lock(conn: &mut PgConnection, key: &str) -> Result<()> {
    sqlx::query(queries::IDEMPOTENCY_LOCK)
        .bind(key)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) fn request_hash(endpoint: &str, target: &str, value: &impl Serialize) -> Result<String> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(endpoint.as_bytes());
    bytes.push(b':');
    bytes.extend_from_slice(target.as_bytes());
    bytes.push(b':');
    bytes.extend_from_slice(&api::canonical(value)?);
    Ok(api::sha(bytes))
}

pub(crate) async fn find_saved_idempotency(
    conn: &mut PgConnection,
    idempotency: &IdempotencyKey<'_>,
    hash: &str,
) -> Result<Option<(u16, Option<Value>)>> {
    sqlx::query(queries::IDEMPOTENCY_DELETE_EXPIRED)
        .bind(idempotency.user)
        .bind(idempotency.scope)
        .bind(idempotency.endpoint)
        .bind(idempotency.key)
        .execute(&mut *conn)
        .await?;
    let record: Option<(String, i32, Option<Value>)> = sqlx::query_as(queries::IDEMPOTENCY_SELECT)
        .bind(idempotency.user)
        .bind(idempotency.scope)
        .bind(idempotency.endpoint)
        .bind(idempotency.key)
        .fetch_optional(&mut *conn)
        .await?;
    match record {
        Some((previous, _, _)) if previous != hash => {
            Err(Error::new(422, "IDEMPOTENCY_KEY_PAYLOAD_MISMATCH"))
        }
        Some((_, code, body)) => {
            let code = u16::try_from(code).map_err(|_| Error::internal())?;
            Ok(Some((code, body)))
        }
        None => Ok(None),
    }
}

pub(crate) async fn store_idempotency(
    conn: &mut PgConnection,
    idempotency: &IdempotencyKey<'_>,
    hash: &str,
    code: u16,
    body: Option<&Value>,
) -> Result<()> {
    sqlx::query(queries::IDEMPOTENCY_INSERT)
        .bind(idempotency.user)
        .bind(idempotency.scope)
        .bind(idempotency.endpoint)
        .bind(idempotency.key)
        .bind(hash)
        .bind(i32::from(code))
        .bind(body)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) fn saved_outcome(code: u16, body: Option<Value>, replayed: ReplayStatus) -> Outcome {
    match body {
        Some(value) => Outcome::Reply {
            code,
            value,
            replayed,
        },
        None => Outcome::Empty { code, replayed },
    }
}

async fn placeholder_password_hash() -> Result<String> {
    let random = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    tokio::task::spawn_blocking(move || auth::password_hash(&random))
        .await
        .map_err(|_| Error::internal())?
        .map_err(|_| Error::internal())
}

pub(crate) async fn insert_pending_account(
    conn: &mut PgConnection,
    id: Uuid,
    email: &str,
    admin_note: Option<&str>,
    global_permissions: &[String],
) -> Result<bool> {
    let hash = placeholder_password_hash().await?;
    let inserted: Option<Uuid> = sqlx::query_scalar(queries::USER_INSERT)
        .bind(id)
        .bind(email)
        .bind(hash)
        .bind(admin_note)
        .bind(global_permissions.to_vec())
        .fetch_optional(&mut *conn)
        .await?;
    Ok(inserted.is_some())
}

pub(crate) async fn load_user_by_id(conn: &mut PgConnection, user: Uuid) -> Result<UserRow> {
    sqlx::query_as(queries::USER_SELECT_BY_ID)
        .bind(user)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(user_not_found)
}

pub(crate) async fn load_user_by_id_for_update(
    conn: &mut PgConnection,
    user: Uuid,
) -> Result<UserRow> {
    sqlx::query_as(queries::USER_SELECT_BY_ID_FOR_UPDATE)
        .bind(user)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(user_not_found)
}

pub(crate) async fn load_user_by_email_for_update(
    conn: &mut PgConnection,
    email: &str,
) -> Result<Option<UserRow>> {
    Ok(sqlx::query_as(queries::USER_SELECT_BY_EMAIL_FOR_UPDATE)
        .bind(email)
        .fetch_optional(&mut *conn)
        .await?)
}

pub(crate) async fn enqueue_credentials(
    conn: &mut PgConnection,
    user: Uuid,
    email: &str,
    event_type: &str,
) -> Result<()> {
    sqlx::query(queries::OUTBOX_INSERT)
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(email)
        .bind(event_type)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) struct CompanySnapshot<'a> {
    pub(crate) id: Uuid,
    pub(crate) name: &'a str,
}

pub(crate) struct UserEvent<'a> {
    pub(crate) action: &'a str,
    pub(crate) actor_id: Uuid,
    pub(crate) actor_email: &'a str,
    pub(crate) company: Option<CompanySnapshot<'a>>,
    pub(crate) target_user_id: Uuid,
    pub(crate) target_email: Option<&'a str>,
    pub(crate) target_name: Option<&'a str>,
    pub(crate) summary: &'a str,
    pub(crate) changed_fields: &'a BTreeMap<String, String>,
}

pub(crate) async fn record_user_event(conn: &mut PgConnection, event: UserEvent<'_>) -> Result<()> {
    let changed = json!(event.changed_fields);
    let company_id = event.company.as_ref().map(|company| company.id);
    let company_name = event.company.as_ref().map(|company| company.name);
    sqlx::query(queries::HISTORY_INSERT)
        .bind(event.action)
        .bind(event.actor_id)
        .bind(event.actor_email)
        .bind(company_id)
        .bind(company_name)
        .bind(event.target_user_id)
        .bind(event.target_email)
        .bind(event.target_name)
        .bind(event.summary)
        .bind(&changed)
        .execute(&mut *conn)
        .await?;
    if let Some(company) = event.company {
        let details = json!({
            "actor_user_id": event.actor_id,
            "actor_email": event.actor_email,
            "company_id": company.id,
            "company_name": company.name,
            "target_user_id": event.target_user_id,
            "target_email": event.target_email,
            "target_name": event.target_name,
            "summary": event.summary,
            "changed_fields": changed,
        });
        crate::application::events::audit(conn, event.actor_id, company.id, event.action, details)
            .await?;
    }
    Ok(())
}

pub(crate) struct CompanyEvent<'a> {
    pub(crate) action: &'a str,
    pub(crate) actor_id: Uuid,
    pub(crate) actor_email: &'a str,
    pub(crate) company_id: Uuid,
    pub(crate) company_name: &'a str,
    pub(crate) target_user_id: Option<Uuid>,
    pub(crate) summary: &'a str,
    pub(crate) changed_fields: &'a BTreeMap<String, String>,
}

pub(crate) async fn record_company_audit(
    conn: &mut PgConnection,
    event: CompanyEvent<'_>,
) -> Result<()> {
    let details = json!({
        "actor_user_id": event.actor_id,
        "actor_email": event.actor_email,
        "company_id": event.company_id,
        "company_name": event.company_name,
        "target_user_id": event.target_user_id,
        "summary": event.summary,
        "changed_fields": event.changed_fields,
    });
    crate::application::events::audit(
        conn,
        event.actor_id,
        event.company_id,
        event.action,
        details,
    )
    .await
}

pub(crate) fn canonical_tenant_permissions<'a>(
    permissions: impl IntoIterator<Item = &'a String>,
) -> Vec<String> {
    let values: Vec<&str> = permissions.into_iter().map(String::as_str).collect();
    TENANT
        .iter()
        .filter(|permission| values.contains(permission))
        .map(|permission| (*permission).to_owned())
        .collect()
}

pub(crate) fn public_global_permissions(permissions: &[String]) -> Vec<String> {
    GLOBAL
        .iter()
        .filter(|permission| permissions.iter().any(|value| value == *permission))
        .map(|permission| (*permission).to_owned())
        .collect()
}

pub(crate) fn all_tenant_permissions() -> Vec<String> {
    TENANT
        .iter()
        .map(|permission| (*permission).to_owned())
        .collect()
}

pub(crate) struct SupportGrantView<'a> {
    pub(crate) grant_id: Uuid,
    pub(crate) company_id: Uuid,
    pub(crate) company_name: &'a str,
    pub(crate) mode: &'a str,
    pub(crate) support_permissions: &'a [String],
    pub(crate) ticket_reference: Option<&'a str>,
    pub(crate) allow_billing_override: bool,
    pub(crate) granted_by_user_id: Uuid,
    pub(crate) granted_at: DateTime<Utc>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
    pub(crate) revoked_at: Option<DateTime<Utc>>,
}

impl<'a> From<&'a GrantByIdRow> for SupportGrantView<'a> {
    fn from(row: &'a GrantByIdRow) -> Self {
        Self {
            grant_id: row.grant_id,
            company_id: row.company_id,
            company_name: &row.company_name,
            mode: &row.mode,
            support_permissions: &row.support_permissions,
            ticket_reference: row.ticket_reference.as_deref(),
            allow_billing_override: row.allow_billing_override,
            granted_by_user_id: row.granted_by_user_id,
            granted_at: row.granted_at,
            expires_at: row.expires_at,
            revoked_at: row.revoked_at,
        }
    }
}

impl<'a> From<&'a UserGrantRow> for SupportGrantView<'a> {
    fn from(row: &'a UserGrantRow) -> Self {
        Self {
            grant_id: row.grant_id,
            company_id: row.company_id,
            company_name: &row.company_name,
            mode: &row.mode,
            support_permissions: &row.support_permissions,
            ticket_reference: row.ticket_reference.as_deref(),
            allow_billing_override: row.allow_billing_override,
            granted_by_user_id: row.granted_by_user_id,
            granted_at: row.granted_at,
            expires_at: row.expires_at,
            revoked_at: row.revoked_at,
        }
    }
}

pub(crate) fn support_grant_json(grant: &SupportGrantView<'_>, now: DateTime<Utc>) -> Value {
    let status = support_grant_status(grant.revoked_at, grant.expires_at, now);
    json!({
        "grant_id": grant.grant_id,
        "company_id": grant.company_id,
        "company_name": grant.company_name,
        "status": status,
        "mode": crate::domain::management::normalize_support_mode(grant.mode),
        "support_permissions": crate::domain::management::support_permissions_with_fallback(
            grant.support_permissions
        ),
        "ticket_reference": grant.ticket_reference,
        "allow_billing_override": grant.allow_billing_override,
        "granted_by_user_id": grant.granted_by_user_id,
        "granted_at": grant.granted_at,
        "expires_at": grant.expires_at,
        "remaining_ttl_sec": if grant.expires_at.is_none() {
            Value::Null
        } else {
            json!(remaining_ttl_sec(grant.expires_at, now, status == "ACTIVE").unwrap_or(0))
        },
    })
}

pub(crate) fn ensure_dashboard_permission(account: &Account) -> Result<()> {
    if has_dashboard_permission(&account.global_permissions) {
        Ok(())
    } else {
        Err(permission_denied())
    }
}

pub(crate) fn ensure_global_permission(account: &Account, permission: &str) -> Result<()> {
    if has_global_permission(&account.global_permissions, permission) {
        Ok(())
    } else {
        Err(permission_denied())
    }
}

pub(crate) async fn active_grant_details(
    conn: &mut PgConnection,
    user: Uuid,
    company: Uuid,
) -> Result<Option<GrantDetailsRow>> {
    Ok(sqlx::query_as(queries::SUPPORT_GRANT_SELECT_ACTIVE_DETAILS)
        .bind(company)
        .bind(user)
        .fetch_optional(&mut *conn)
        .await?)
}

pub(crate) async fn role_permissions(
    conn: &mut PgConnection,
    company: Uuid,
    role: Option<&str>,
) -> Result<Vec<String>> {
    let Some(role) = role else {
        return Ok(Vec::new());
    };
    Ok(
        sqlx::query_scalar(crate::infrastructure::queries::access::ACCESS_SELECT_TENANT_ROLES)
            .bind(company)
            .bind(role)
            .fetch_optional(&mut *conn)
            .await?
            .unwrap_or_default(),
    )
}
