use super::memberships::{direct_permissions, normalize_create_member_fields};
use super::{
    CompanySnapshot, IdempotencyKey, MembershipActivation, SupportGrantView, UserEvent,
    UserGrantRow, UserListRow, UserMembershipRow, account_frozen_target, authenticated_account,
    company_status, fetch_now, find_saved_idempotency, idempotency_key, insert_pending_account,
    load_user_by_email_for_update, load_user_by_id, load_user_by_id_for_update, lock_company,
    lock_idempotency, pair_or_global_lock, parse_company_id, parse_user_path, privilege_escalation,
    public_global_permissions, record_user_event, request_hash, require_global_admin,
    saved_outcome, self_modification_forbidden, state_conflict, store_idempotency,
    support_grant_json, validation_error,
};
use crate::application::{Outcome, ReplayStatus, RequestContext};
use crate::domain::error::{Error, Result};
use crate::domain::management::{
    ACCOUNT_CREATED_EVENT, ACCOUNT_RESTRICTION_TYPES, CREDENTIALS_RESEND_EVENT,
    GLOBAL_USERS_MANAGE, account_status, effective_company_restriction, effective_state,
    local_today, normalize_email, normalize_global_permissions, timezone_or_utc,
};
use crate::infrastructure::queries::management as queries;
use crate::infrastructure::support as api;
use crate::state::App;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

const LIST_ENDPOINT: &str = "GET /api/v1/vendor/users";
const CREATE_ENDPOINT: &str = "POST /api/v1/vendor/users";
const RESEND_ENDPOINT: &str = "POST /api/v1/vendor/users/{user_id}/resend-credentials";
const GLOBAL_ADMIN_LOCK: &str = "management:global_admin";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InitialMembershipRequest {
    company_id: Option<String>,
    full_name: Option<String>,
    position: Option<String>,
    expires_at: Option<String>,
    tenant_permissions: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateGlobalUserRequest {
    email: Option<String>,
    admin_note: Option<String>,
    global_permissions: Option<Vec<String>>,
    initial_membership: Option<InitialMembershipRequest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateGlobalUserRequest {
    admin_note: Option<String>,
    global_permissions: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FreezeAccountRequest {
    #[serde(rename = "type")]
    restriction_type: Option<String>,
    reason: Option<String>,
    until_at: Option<String>,
    support_contact: Option<String>,
}

struct ListFilters {
    search: Option<String>,
    account_status: String,
    first_login: String,
    scope: String,
    sort: String,
    limit: i64,
    cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct UsersCursor {
    format_version: u8,
    key_id: String,
    endpoint_id: String,
    user_id: Uuid,
    filter_hash: String,
    limit: i64,
    sort: String,
    sort_value: Option<String>,
    last_id: Uuid,
    issued_at_sec: i64,
}

fn parse_list_query(raw: Option<&str>) -> Result<ListFilters> {
    let mut search: Option<String> = None;
    let mut account_status = "ALL".to_owned();
    let mut first_login = "ALL".to_owned();
    let mut scope = "ALL".to_owned();
    let mut sort = "EMAIL_ASC".to_owned();
    let mut limit = 50;
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut invalid: Vec<String> = Vec::new();
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let key = key.as_ref();
        let value = value.into_owned();
        if !seen.insert(key.to_owned()) {
            invalid.push(key.to_owned());
            continue;
        }
        match key {
            "search" => {
                let trimmed = value.trim();
                if trimmed.chars().count() > 256 || trimmed.contains('\0') {
                    invalid.push("search".to_owned());
                } else if !trimmed.is_empty() {
                    search = Some(trimmed.to_owned());
                }
            }
            "account_status" => {
                if matches!(value.as_str(), "ALL" | "ACTIVE" | "FROZEN") {
                    account_status = value;
                } else {
                    invalid.push("account_status".to_owned());
                }
            }
            "first_login" => {
                if matches!(value.as_str(), "ALL" | "PENDING" | "LOGGED_IN") {
                    first_login = value;
                } else {
                    invalid.push("first_login".to_owned());
                }
            }
            "scope" => {
                if matches!(
                    value.as_str(),
                    "ALL" | "GLOBAL_ADMIN" | "NO_COMPANIES" | "HAS_SUPPORT_GRANT"
                ) {
                    scope = value;
                } else {
                    invalid.push("scope".to_owned());
                }
            }
            "sort" => {
                if matches!(
                    value.as_str(),
                    "EMAIL_ASC" | "CREATED_DESC" | "LAST_LOGIN_DESC"
                ) {
                    sort = value;
                } else {
                    invalid.push("sort".to_owned());
                }
            }
            "limit" => match value.parse::<i64>() {
                Ok(parsed) if (1..=100).contains(&parsed) => limit = parsed,
                _ => invalid.push("limit".to_owned()),
            },
            "cursor" => cursor = Some(value),
            _ => invalid.push(key.to_owned()),
        }
    }
    if !invalid.is_empty() {
        let fields: Vec<&str> = invalid.iter().map(String::as_str).collect();
        return Err(validation_error(&fields));
    }
    Ok(ListFilters {
        search,
        account_status,
        first_login,
        scope,
        sort,
        limit,
        cursor,
    })
}

fn page_items(rows: &[UserListRow]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            let company_names = row
                .company_names
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            json!({
                "user_id": row.id,
                "email": row.email,
                "account_status": account_status(row.frozen),
                "last_login_at": row.last_login_at,
                "global_permissions": public_global_permissions(&row.global_permissions),
                "admin_note": row.admin_note,
                "created_at": row.created_at,
                "membership_count": row.membership_count,
                "company_names_summary": company_names,
                "has_active_support_grant": row.has_active_support_grant,
            })
        })
        .collect()
}

pub(crate) async fn list_users(
    app: App,
    context: RequestContext,
    raw_query: Option<String>,
) -> Result<Outcome> {
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let filters = parse_list_query(raw_query.as_deref())?;
    let hash = api::sha(api::canonical(&json!({
        "search": filters.search,
        "account_status": filters.account_status,
        "first_login": filters.first_login,
        "scope": filters.scope,
        "sort": filters.sort,
    }))?);
    let invalid_cursor = || Error::new(422, "INVALID_PAGINATION_CURSOR");
    let mut cursor_email = None;
    let mut cursor_created = None;
    let mut cursor_last_has_ts = None;
    let mut cursor_last_ts = None;
    let mut cursor_id = None;
    if let Some(raw) = filters.cursor.as_deref() {
        let cursor: UsersCursor = api::verify(&app.cursor_key, raw).ok_or_else(invalid_cursor)?;
        let now = Utc::now().timestamp();
        if cursor.format_version != 1
            || cursor.key_id != app.cursor_key_id
            || cursor.endpoint_id != LIST_ENDPOINT
            || cursor.user_id != who.sub
            || cursor.filter_hash != hash
            || cursor.limit != filters.limit
            || cursor.sort != filters.sort
            || !(now - 3599..=now).contains(&cursor.issued_at_sec)
        {
            return Err(invalid_cursor());
        }
        cursor_id = Some(cursor.last_id);
        match filters.sort.as_str() {
            "EMAIL_ASC" => {
                cursor_email = Some(cursor.sort_value.ok_or_else(invalid_cursor)?);
            }
            "CREATED_DESC" => {
                let raw_value = cursor.sort_value.ok_or_else(invalid_cursor)?;
                cursor_created = Some(
                    DateTime::parse_from_rfc3339(&raw_value)
                        .map_err(|_| invalid_cursor())?
                        .with_timezone(&Utc),
                );
            }
            _ => {
                cursor_last_has_ts = Some(cursor.sort_value.is_some());
                cursor_last_ts = cursor
                    .sort_value
                    .as_deref()
                    .map(|value| {
                        DateTime::parse_from_rfc3339(value)
                            .map(|instant| instant.with_timezone(&Utc))
                            .map_err(|_| invalid_cursor())
                    })
                    .transpose()?;
            }
        }
    }
    let rows: Vec<UserListRow> = sqlx::query_as(queries::USER_LIST_GLOBAL)
        .bind(filters.search.as_deref())
        .bind(&filters.account_status)
        .bind(&filters.first_login)
        .bind(&filters.scope)
        .bind(&filters.sort)
        .bind(filters.limit + 1)
        .bind(cursor_email.as_deref())
        .bind(cursor_created)
        .bind(cursor_last_has_ts)
        .bind(cursor_last_ts)
        .bind(cursor_id)
        .fetch_all(&mut *tx)
        .await?;
    let has_more = rows.len() as i64 > filters.limit;
    let next_cursor = if has_more {
        rows.get(filters.limit as usize - 1)
            .map(|row| {
                let sort_value = match filters.sort.as_str() {
                    "EMAIL_ASC" => Some(row.email.clone()),
                    "CREATED_DESC" => Some(row.created_at.to_rfc3339()),
                    _ => row.last_login_at.map(|value| value.to_rfc3339()),
                };
                api::sign(
                    &app.cursor_key,
                    &UsersCursor {
                        format_version: 1,
                        key_id: app.cursor_key_id.clone(),
                        endpoint_id: LIST_ENDPOINT.to_owned(),
                        user_id: who.sub,
                        filter_hash: hash.clone(),
                        limit: filters.limit,
                        sort: filters.sort.clone(),
                        sort_value,
                        last_id: row.id,
                        issued_at_sec: Utc::now().timestamp(),
                    },
                )
            })
            .transpose()?
    } else {
        None
    };
    let items = page_items(&rows[..rows.len().min(filters.limit as usize)]);
    tx.commit().await?;
    Ok(Outcome::Json(json!({
        "items": items,
        "next_cursor": next_cursor,
        "has_more": has_more,
    })))
}

async fn account_response(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value> {
    let user = load_user_by_id(conn, user_id).await?;
    let memberships: Vec<UserMembershipRow> = sqlx::query_as(queries::USER_MEMBERSHIPS)
        .bind(user_id)
        .fetch_all(&mut *conn)
        .await?;
    let grants: Vec<UserGrantRow> = sqlx::query_as(queries::USER_SUPPORT_GRANTS)
        .bind(user_id)
        .fetch_all(&mut *conn)
        .await?;
    let membership_values: Vec<Value> = memberships
        .iter()
        .map(|row| {
            let direct = direct_permissions(&row.permissions, &row.role_permissions);
            let today = local_today(timezone_or_utc(&row.business_timezone), now);
            let status = effective_company_restriction(
                row.restriction.as_deref(),
                row.company_expires_at,
                today,
            );
            json!({
                "company_id": row.company_id,
                "company_name": row.company_name,
                "company_status": company_status(status),
                "full_name": row.full_name,
                "position": row.position,
                "manual_state": row.manual_state,
                "effective_state": effective_state(&row.manual_state, row.is_expired),
                "is_expired": row.is_expired,
                "expires_at": row.expires_at,
                "business_timezone": row.business_timezone,
                "active_employees_count": row.active_employees_count,
                "max_employees": row.max_employees,
                "tenant_permissions": direct,
            })
        })
        .collect();
    let grant_values: Vec<Value> = grants
        .iter()
        .map(|row| support_grant_json(&SupportGrantView::from(row), now))
        .collect();
    let restriction = if user.frozen {
        user.restriction_value()
    } else {
        Value::Null
    };
    Ok(json!({
        "user_id": user.id,
        "email": user.email,
        "account_status": account_status(user.frozen),
        "admin_note": user.admin_note,
        "global_permissions": public_global_permissions(&user.global_permissions),
        "created_at": user.created_at,
        "last_login_at": user.last_login_at,
        "restriction": restriction,
        "memberships": membership_values,
        "support_grants": grant_values,
    }))
}

pub(crate) async fn user_detail(
    app: App,
    user_path: String,
    context: RequestContext,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let now = fetch_now(&mut tx).await?;
    let response = account_response(&mut tx, user_id, now).await?;
    tx.commit().await?;
    Ok(Outcome::Json(response))
}

struct InitialMembership {
    company_id: Uuid,
    full_name: String,
    position: Option<String>,
    expires_at: Option<NaiveDate>,
    tenant_permissions: Vec<String>,
}

pub(crate) async fn create_user(
    app: App,
    context: RequestContext,
    body: Result<CreateGlobalUserRequest>,
) -> Result<Outcome> {
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let key = idempotency_key(&context)?;
    let request = body?;
    let now = fetch_now(&mut tx).await?;
    let mut invalid: Vec<&'static str> = Vec::new();
    let email = match request.email.as_deref() {
        Some(raw) => match normalize_email(raw) {
            Some(email) => Some(email),
            None => {
                invalid.push("email");
                None
            }
        },
        None => {
            invalid.push("email");
            None
        }
    };
    let admin_note = match request.admin_note {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.chars().count() > 2000 {
                invalid.push("admin_note");
                None
            } else if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    let global_permissions = match request.global_permissions {
        None => Some(Vec::new()),
        Some(values) => match normalize_global_permissions(&values) {
            Some(permissions) => Some(permissions),
            None => {
                invalid.push("global_permissions");
                None
            }
        },
    };
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    let global_permissions = global_permissions.ok_or_else(Error::internal)?;
    if global_permissions
        .iter()
        .any(|permission| !account.has_global_permission(permission))
    {
        return Err(privilege_escalation());
    }
    let email = email.ok_or_else(Error::internal)?;
    let mut locked_company = None;
    let initial_membership = if let Some(initial) = request.initial_membership {
        let company_id = match initial.company_id.as_deref() {
            Some(raw) => parse_company_id(raw)?,
            None => {
                invalid.push("company_id");
                Uuid::nil()
            }
        };
        if initial.company_id.is_none() {
            return Err(validation_error(&invalid));
        }
        let company = lock_company(&mut tx, company_id).await?;
        let today = local_today(timezone_or_utc(&company.business_timezone), now);
        let fields = normalize_create_member_fields(
            initial.full_name,
            initial.position,
            initial.expires_at,
            initial.tenant_permissions,
            today,
        )?;
        locked_company = Some(company);
        Some(InitialMembership {
            company_id,
            full_name: fields.full_name,
            position: fields.position,
            expires_at: fields.expires_at,
            tenant_permissions: fields.tenant_permissions,
        })
    } else {
        None
    };
    let hash_value = json!({
        "email": email,
        "admin_note": admin_note,
        "global_permissions": global_permissions,
        "initial_membership": initial_membership.as_ref().map(|initial| json!({
            "company_id": initial.company_id,
            "full_name": initial.full_name,
            "position": initial.position,
            "expires_at": initial.expires_at,
            "tenant_permissions": initial.tenant_permissions,
        })),
    });
    let hash = request_hash(CREATE_ENDPOINT, "", &hash_value)?;
    let idempotency = IdempotencyKey::new(who.sub, "global", CREATE_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }
    pair_or_global_lock(&mut tx, GLOBAL_ADMIN_LOCK).await?;
    if load_user_by_email_for_update(&mut tx, &email)
        .await?
        .is_some()
    {
        return Err(Error::new(409, "STATE_CONFLICT"));
    }
    if let (Some(company), Some(_)) = (&locked_company, &initial_membership) {
        let today = local_today(timezone_or_utc(&company.business_timezone), now);
        super::ensure_employee_capacity(&mut tx, company, today, MembershipActivation::NewlyActive)
            .await?;
    }
    let user_id = Uuid::new_v4();
    let inserted = insert_pending_account(
        &mut tx,
        user_id,
        &email,
        admin_note.as_deref(),
        &global_permissions,
    )
    .await?;
    if !inserted {
        return Err(Error::new(409, "STATE_CONFLICT"));
    }
    super::enqueue_credentials(&mut tx, user_id, &email, ACCOUNT_CREATED_EVENT).await?;
    let mut user_changes = BTreeMap::new();
    user_changes.insert("email".to_owned(), email.clone());
    if let Some(note) = &admin_note {
        user_changes.insert("admin_note".to_owned(), note.clone());
    }
    if !global_permissions.is_empty() {
        user_changes.insert(
            "global_permissions".to_owned(),
            global_permissions.join(","),
        );
    }
    record_user_event(
        &mut tx,
        UserEvent {
            action: "USER_CREATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: None,
            target_user_id: user_id,
            target_email: Some(&email),
            target_name: None,
            summary: "Создан глобальный аккаунт пользователя",
            changed_fields: &user_changes,
        },
    )
    .await?;
    if let (Some(company), Some(initial)) = (locked_company, initial_membership) {
        sqlx::query(queries::MEMBERSHIP_INSERT)
            .bind(user_id)
            .bind(initial.company_id)
            .bind(initial.tenant_permissions.clone())
            .bind(&initial.full_name)
            .bind(initial.position.as_deref())
            .bind(initial.expires_at)
            .execute(&mut *tx)
            .await?;
        let mut membership_changes = BTreeMap::new();
        membership_changes.insert("full_name".to_owned(), initial.full_name.clone());
        membership_changes.insert(
            "expires_at".to_owned(),
            initial
                .expires_at
                .map_or_else(|| "null".to_owned(), |date| date.to_string()),
        );
        membership_changes.insert(
            "tenant_permissions".to_owned(),
            initial.tenant_permissions.join(","),
        );
        record_user_event(
            &mut tx,
            UserEvent {
                action: "MEMBERSHIP_CREATED",
                actor_id: who.sub,
                actor_email: &account.email,
                company: Some(CompanySnapshot {
                    id: company.id,
                    name: &company.name,
                }),
                target_user_id: user_id,
                target_email: Some(&email),
                target_name: Some(&initial.full_name),
                summary: "Создано членство пользователя в компании",
                changed_fields: &membership_changes,
            },
        )
        .await?;
    }
    let response_body = account_response(&mut tx, user_id, now).await?;
    store_idempotency(&mut tx, &idempotency, &hash, 201, Some(&response_body)).await?;
    tx.commit().await?;
    Ok(Outcome::Reply {
        code: 201,
        value: response_body,
        replayed: ReplayStatus::Original,
    })
}

pub(crate) async fn update_user(
    app: App,
    user_path: String,
    context: RequestContext,
    body: Result<UpdateGlobalUserRequest>,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let request = body?;
    let now = fetch_now(&mut tx).await?;
    pair_or_global_lock(&mut tx, GLOBAL_ADMIN_LOCK).await?;
    let target = load_user_by_id_for_update(&mut tx, user_id).await?;
    let mut invalid = Vec::new();
    let admin_note = match request.admin_note {
        None => target.admin_note.clone(),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.chars().count() > 2000 {
                invalid.push("admin_note");
                target.admin_note.clone()
            } else if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    let old_permissions = public_global_permissions(&target.global_permissions);
    let new_permissions = match request.global_permissions {
        None => old_permissions.clone(),
        Some(values) => match normalize_global_permissions(&values) {
            Some(permissions) => permissions,
            None => {
                invalid.push("global_permissions");
                old_permissions.clone()
            }
        },
    };
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    let old_set: HashSet<&str> = old_permissions.iter().map(String::as_str).collect();
    let new_set: HashSet<&str> = new_permissions.iter().map(String::as_str).collect();
    for permission in old_set.symmetric_difference(&new_set) {
        if !account.has_global_permission(permission) {
            return Err(privilege_escalation());
        }
    }
    let had_admin = old_set.contains(GLOBAL_USERS_MANAGE);
    let has_admin = new_set.contains(GLOBAL_USERS_MANAGE);
    if who.sub == user_id && had_admin && !has_admin {
        return Err(self_modification_forbidden());
    }
    if had_admin && !has_admin && !target.frozen {
        let others: i32 = sqlx::query_scalar(queries::GLOBAL_ADMIN_OTHER_COUNT)
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
        if others == 0 {
            return Err(state_conflict());
        }
    }
    sqlx::query(queries::USER_UPDATE_GLOBAL)
        .bind(user_id)
        .bind(admin_note.as_deref())
        .bind(new_permissions.clone())
        .execute(&mut *tx)
        .await?;
    let mut changes = BTreeMap::new();
    if target.admin_note != admin_note {
        changes.insert(
            "admin_note".to_owned(),
            admin_note.clone().unwrap_or_else(|| "null".to_owned()),
        );
    }
    if old_permissions != new_permissions {
        changes.insert("global_permissions".to_owned(), new_permissions.join(","));
    }
    record_user_event(
        &mut tx,
        UserEvent {
            action: "USER_UPDATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: None,
            target_user_id: target.id,
            target_email: Some(&target.email),
            target_name: None,
            summary: "Изменены параметры глобального аккаунта",
            changed_fields: &changes,
        },
    )
    .await?;
    let response_body = account_response(&mut tx, user_id, now).await?;
    tx.commit().await?;
    Ok(Outcome::Json(response_body))
}

pub(crate) async fn resend_credentials(
    app: App,
    user_path: String,
    context: RequestContext,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let key = idempotency_key(&context)?;
    let hash = request_hash(RESEND_ENDPOINT, &user_id.to_string(), &json!({}))?;
    let idempotency = IdempotencyKey::new(who.sub, "global", RESEND_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }
    let target = load_user_by_id_for_update(&mut tx, user_id).await?;
    if target.frozen {
        return Err(account_frozen_target(&target));
    }
    if target.last_login_at.is_some() {
        return Err(state_conflict());
    }
    let cooling: bool = sqlx::query_scalar(queries::OUTBOX_RESEND_COOLDOWN)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
    if cooling {
        return Err(Error::new(429, "RATE_LIMITED"));
    }
    super::enqueue_credentials(&mut tx, user_id, &target.email, CREDENTIALS_RESEND_EVENT).await?;
    let mut changes = BTreeMap::new();
    changes.insert("credentials_requested".to_owned(), "true".to_owned());
    record_user_event(
        &mut tx,
        UserEvent {
            action: "USER_CREDENTIALS_RESENT",
            actor_id: who.sub,
            actor_email: &account.email,
            company: None,
            target_user_id: target.id,
            target_email: Some(&target.email),
            target_name: None,
            summary: "Повторно запрошена выдача учётных данных",
            changed_fields: &changes,
        },
    )
    .await?;
    store_idempotency(&mut tx, &idempotency, &hash, 204, None).await?;
    tx.commit().await?;
    Ok(Outcome::Empty {
        code: 204,
        replayed: ReplayStatus::Original,
    })
}

pub(crate) async fn freeze_user(
    app: App,
    user_path: String,
    context: RequestContext,
    body: Result<FreezeAccountRequest>,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let request = body?;
    let now = fetch_now(&mut tx).await?;
    if who.sub == user_id {
        return Err(self_modification_forbidden());
    }
    pair_or_global_lock(&mut tx, GLOBAL_ADMIN_LOCK).await?;
    let target = load_user_by_id_for_update(&mut tx, user_id).await?;
    let mut invalid: Vec<&'static str> = Vec::new();
    let kind = request
        .restriction_type
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !ACCOUNT_RESTRICTION_TYPES.contains(&kind.as_str()) {
        invalid.push("type");
    }
    let reason = request.reason.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 2000 {
            invalid.push("reason");
            None
        } else {
            Some(trimmed.to_owned())
        }
    });
    if reason.is_none() && !invalid.contains(&"reason") {
        invalid.push("reason");
    }
    let until_at = match request.until_at {
        None => None,
        Some(raw) => match DateTime::parse_from_rfc3339(raw.trim()) {
            Ok(value) => Some(value.with_timezone(&Utc)),
            Err(_) => {
                invalid.push("until_at");
                None
            }
        },
    };
    let support_contact = match request.support_contact {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.chars().count() > 320 {
                invalid.push("support_contact");
                None
            } else if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    let reason = reason.ok_or_else(Error::internal)?;
    let was_admin = !target.frozen
        && public_global_permissions(&target.global_permissions)
            .iter()
            .any(|permission| permission == GLOBAL_USERS_MANAGE);
    if was_admin {
        let others: i32 = sqlx::query_scalar(queries::GLOBAL_ADMIN_OTHER_COUNT)
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
        if others == 0 {
            return Err(state_conflict());
        }
    }
    sqlx::query(queries::USER_FREEZE)
        .bind(user_id)
        .bind(&kind)
        .bind(&reason)
        .bind(now)
        .bind(until_at)
        .bind(support_contact.as_deref())
        .execute(&mut *tx)
        .await?;
    sqlx::query(queries::USER_REVOKE_SESSIONS)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    let mut changes = BTreeMap::new();
    changes.insert("account_status".to_owned(), "FROZEN".to_owned());
    changes.insert("type".to_owned(), kind);
    changes.insert("reason".to_owned(), reason);
    if let Some(until) = until_at {
        changes.insert("until_at".to_owned(), until.to_rfc3339());
    }
    if let Some(contact) = &support_contact {
        changes.insert("support_contact".to_owned(), contact.clone());
    }
    record_user_event(
        &mut tx,
        UserEvent {
            action: "USER_FROZEN",
            actor_id: who.sub,
            actor_email: &account.email,
            company: None,
            target_user_id: target.id,
            target_email: Some(&target.email),
            target_name: None,
            summary: "Глобальный аккаунт заморожен",
            changed_fields: &changes,
        },
    )
    .await?;
    let response_body = account_response(&mut tx, user_id, now).await?;
    tx.commit().await?;
    Ok(Outcome::Json(response_body))
}

pub(crate) async fn unfreeze_user(
    app: App,
    user_path: String,
    context: RequestContext,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let now = fetch_now(&mut tx).await?;
    pair_or_global_lock(&mut tx, GLOBAL_ADMIN_LOCK).await?;
    let target = load_user_by_id_for_update(&mut tx, user_id).await?;
    if target.frozen {
        sqlx::query(queries::USER_UNFREEZE)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        let mut changes = BTreeMap::new();
        changes.insert("account_status".to_owned(), "ACTIVE".to_owned());
        changes.insert("restriction".to_owned(), "null".to_owned());
        record_user_event(
            &mut tx,
            UserEvent {
                action: "USER_UNFROZEN",
                actor_id: who.sub,
                actor_email: &account.email,
                company: None,
                target_user_id: target.id,
                target_email: Some(&target.email),
                target_name: None,
                summary: "Глобальный аккаунт разморожен",
                changed_fields: &changes,
            },
        )
        .await?;
    }
    let response_body = account_response(&mut tx, user_id, now).await?;
    tx.commit().await?;
    Ok(Outcome::Json(response_body))
}
