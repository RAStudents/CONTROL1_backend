use super::{
    CompanySnapshot, GrantByIdRow, IdempotencyKey, SupportGrantView, UserEvent,
    authenticated_account, fetch_now, find_saved_idempotency, grant_not_found, idempotency_key,
    load_user_by_id, lock_idempotency, pair_or_global_lock, parse_company_id, parse_grant_path,
    parse_user_path, privilege_escalation, read_company, record_user_event, request_hash,
    require_global_admin, saved_outcome, state_conflict, store_idempotency, support_grant_json,
    validation_error,
};
use crate::application::{Outcome, ReplayStatus, RequestContext};
use crate::domain::error::{Error, Result};
use crate::domain::management::{
    COMPANIES_FREEZE, SUPPORT_MODES, effective_support_permissions, normalize_support_mode,
    normalize_support_permissions, support_grant_status, support_permissions_with_fallback,
};
use crate::infrastructure::queries::management as queries;
use crate::state::App;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const CREATE_ENDPOINT: &str = "POST /api/v1/vendor/users/{user_id}/support-grants";

struct GrantFields {
    mode: String,
    support_permissions: Vec<String>,
    ticket_reference: Option<String>,
    allow_billing_override: bool,
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSupportGrantRequest {
    company_id: Option<String>,
    mode: Option<String>,
    support_permissions: Option<Vec<String>>,
    ticket_reference: Option<String>,
    allow_billing_override: Option<bool>,
    expires_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSupportGrantRequest {
    mode: Option<String>,
    support_permissions: Option<Vec<String>>,
    ticket_reference: Option<String>,
    allow_billing_override: Option<bool>,
    expires_at: Option<String>,
    clear_expires_at: Option<bool>,
}

fn parse_optional_text(
    raw: Option<String>,
    max_chars: usize,
    field: &'static str,
    invalid: &mut Vec<&'static str>,
) -> Option<Option<String>> {
    match raw {
        None => None,
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.chars().count() > max_chars {
                invalid.push(field);
                None
            } else if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(trimmed.to_owned()))
            }
        }
    }
}

fn parse_optional_expiry(
    raw: Option<String>,
    field: &'static str,
    invalid: &mut Vec<&'static str>,
) -> Option<Option<DateTime<Utc>>> {
    raw.map(|value| match DateTime::parse_from_rfc3339(value.trim()) {
        Ok(instant) => Some(instant.with_timezone(&Utc)),
        Err(_) => {
            invalid.push(field);
            None
        }
    })
}

fn support_grant_pair_key(user_id: Uuid, company_id: Uuid) -> String {
    format!("management:support_grant:{user_id}:{company_id}")
}

fn mode_allows_permissions(mode: &str, permissions: &[String]) -> bool {
    !permissions.is_empty()
        && effective_support_permissions(mode, permissions).as_slice() == permissions
}

fn grant_changes(grant: &GrantByIdRow, next: &GrantFields) -> BTreeMap<String, String> {
    let mut changes = BTreeMap::new();
    if normalize_support_mode(&grant.mode) != normalize_support_mode(&next.mode) {
        changes.insert("mode".to_owned(), normalize_support_mode(&next.mode));
    }
    let old_permissions = support_permissions_with_fallback(&grant.support_permissions);
    if old_permissions != next.support_permissions {
        changes.insert(
            "support_permissions".to_owned(),
            next.support_permissions.join(","),
        );
    }
    if grant.ticket_reference != next.ticket_reference {
        changes.insert(
            "ticket_reference".to_owned(),
            next.ticket_reference
                .as_deref()
                .unwrap_or("null")
                .to_owned(),
        );
    }
    if grant.allow_billing_override != next.allow_billing_override {
        changes.insert(
            "allow_billing_override".to_owned(),
            next.allow_billing_override.to_string(),
        );
    }
    if grant.expires_at != next.expires_at {
        changes.insert(
            "expires_at".to_owned(),
            next.expires_at
                .map_or_else(|| "null".to_owned(), |value| value.to_rfc3339()),
        );
    }
    changes
}

fn grant_dto(row: &GrantByIdRow, now: DateTime<Utc>) -> Value {
    support_grant_json(&SupportGrantView::from(row), now)
}

pub(crate) async fn create_support_grant(
    app: App,
    user_path: String,
    context: RequestContext,
    body: Result<CreateSupportGrantRequest>,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let key = idempotency_key(&context)?;
    let request = body?;
    let now = fetch_now(&mut tx).await?;
    let mut invalid = Vec::new();
    let company_id = match request.company_id.as_deref() {
        Some(raw) => parse_company_id(raw)?,
        None => {
            invalid.push("company_id");
            Uuid::nil()
        }
    };
    let mode = request.mode.unwrap_or_default().trim().to_owned();
    if !SUPPORT_MODES.contains(&mode.as_str()) {
        invalid.push("mode");
    }
    let permissions = match request.support_permissions {
        Some(values) => match normalize_support_permissions(&values) {
            Some(permissions) if !permissions.is_empty() => Some(permissions),
            _ => {
                invalid.push("support_permissions");
                None
            }
        },
        None => {
            invalid.push("support_permissions");
            None
        }
    };
    if SUPPORT_MODES.contains(&mode.as_str())
        && let Some(permissions) = permissions.as_deref()
        && !mode_allows_permissions(&mode, permissions)
    {
        invalid.push("support_permissions");
    }
    let ticket_reference = parse_optional_text(
        request.ticket_reference,
        200,
        "ticket_reference",
        &mut invalid,
    )
    .unwrap_or(None);
    let allow_billing_override = request.allow_billing_override.unwrap_or(false);
    let expires_at = match parse_optional_expiry(request.expires_at, "expires_at", &mut invalid) {
        Some(Some(instant)) if instant <= now => {
            invalid.push("expires_at");
            None
        }
        Some(other) => other,
        None => None,
    };
    if allow_billing_override && !account.has_global_permission(COMPANIES_FREEZE) {
        return Err(privilege_escalation());
    }
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    let permissions = permissions.ok_or_else(Error::internal)?;
    let target = load_user_by_id(&mut tx, user_id).await?;
    let company = read_company(&mut tx, company_id).await?;
    let hash_value = json!({
        "company_id": company_id,
        "mode": mode,
        "support_permissions": permissions,
        "ticket_reference": ticket_reference,
        "allow_billing_override": allow_billing_override,
        "expires_at": expires_at,
    });
    let target_ref = format!("{user_id}:{company_id}");
    let hash = request_hash(CREATE_ENDPOINT, &target_ref, &hash_value)?;
    let idempotency = IdempotencyKey::new(who.sub, "global", CREATE_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }
    let pair_key = support_grant_pair_key(user_id, company_id);
    pair_or_global_lock(&mut tx, &pair_key).await?;
    let existing = sqlx::query_scalar::<_, Uuid>(queries::SUPPORT_GRANT_SELECT_ACTIVE_FOR_PAIR)
        .bind(user_id)
        .bind(company_id)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_some() {
        return Err(Error::new(409, "SUPPORT_GRANT_ALREADY_EXISTS"));
    }
    let grant_id = Uuid::new_v4();
    sqlx::query(queries::SUPPORT_GRANT_INSERT)
        .bind(grant_id)
        .bind(company_id)
        .bind(user_id)
        .bind(&mode)
        .bind(permissions.clone())
        .bind(ticket_reference.as_deref())
        .bind(allow_billing_override)
        .bind(who.sub)
        .bind(expires_at)
        .execute(&mut *tx)
        .await?;
    let row: GrantByIdRow = sqlx::query_as(queries::SUPPORT_GRANT_SELECT_FOR_UPDATE)
        .bind(grant_id)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
    let response_body = grant_dto(&row, now);
    let mut changes = BTreeMap::new();
    changes.insert("company_id".to_owned(), company_id.to_string());
    changes.insert("mode".to_owned(), mode.clone());
    changes.insert("support_permissions".to_owned(), permissions.join(","));
    changes.insert(
        "allow_billing_override".to_owned(),
        allow_billing_override.to_string(),
    );
    changes.insert(
        "expires_at".to_owned(),
        expires_at.map_or_else(|| "null".to_owned(), |value| value.to_rfc3339()),
    );
    record_user_event(
        &mut tx,
        UserEvent {
            action: "SUPPORT_GRANT_CREATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: Some(CompanySnapshot {
                id: company.id,
                name: &company.name,
            }),
            target_user_id: target.id,
            target_email: Some(&target.email),
            target_name: None,
            summary: "Выдан грант технической поддержки",
            changed_fields: &changes,
        },
    )
    .await?;
    store_idempotency(&mut tx, &idempotency, &hash, 201, Some(&response_body)).await?;
    tx.commit().await?;
    Ok(Outcome::Reply {
        code: 201,
        value: response_body,
        replayed: ReplayStatus::Original,
    })
}

pub(crate) async fn update_support_grant(
    app: App,
    (user_path, grant_path): (String, String),
    context: RequestContext,
    body: Result<UpdateSupportGrantRequest>,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let grant_id = parse_grant_path(&grant_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let request = body?;
    let mode_requested = request.mode.is_some();
    let permissions_requested = request.support_permissions.is_some();
    let company_id = sqlx::query_scalar::<_, Uuid>(queries::SUPPORT_GRANT_SELECT_COMPANY)
        .bind(grant_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(grant_not_found)?;
    let pair_key = support_grant_pair_key(user_id, company_id);
    pair_or_global_lock(&mut tx, &pair_key).await?;
    let grant: GrantByIdRow = sqlx::query_as(queries::SUPPORT_GRANT_SELECT_FOR_UPDATE)
        .bind(grant_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(grant_not_found)?;
    if grant.revoked_at.is_some() {
        return Err(state_conflict());
    }
    let now = fetch_now(&mut tx).await?;
    let target = load_user_by_id(&mut tx, user_id).await?;
    let mut invalid = Vec::new();
    let mode = match request.mode {
        None => normalize_support_mode(&grant.mode),
        Some(raw) => {
            let trimmed = raw.trim().to_owned();
            if SUPPORT_MODES.contains(&trimmed.as_str()) {
                trimmed
            } else {
                invalid.push("mode");
                normalize_support_mode(&grant.mode)
            }
        }
    };
    let permissions = match request.support_permissions {
        None => support_permissions_with_fallback(&grant.support_permissions),
        Some(values) => match normalize_support_permissions(&values) {
            Some(permissions) if !permissions.is_empty() => permissions,
            _ => {
                invalid.push("support_permissions");
                support_permissions_with_fallback(&grant.support_permissions)
            }
        },
    };
    let rights_invalid = invalid
        .iter()
        .any(|field| *field == "mode" || *field == "support_permissions");
    if (mode_requested || permissions_requested)
        && !rights_invalid
        && !mode_allows_permissions(&mode, &permissions)
    {
        invalid.push("support_permissions");
    }
    let ticket_reference = match parse_optional_text(
        request.ticket_reference,
        200,
        "ticket_reference",
        &mut invalid,
    ) {
        Some(value) => value,
        None => grant.ticket_reference.clone(),
    };
    let allow_billing_override = match request.allow_billing_override {
        None => grant.allow_billing_override,
        Some(value) => {
            let changes_override = value != grant.allow_billing_override;
            if !account.has_global_permission(COMPANIES_FREEZE) && (value || changes_override) {
                return Err(privilege_escalation());
            }
            value
        }
    };
    let clear = request.clear_expires_at.unwrap_or(false);
    if clear && request.expires_at.is_some() {
        invalid.push("expires_at");
    }
    let expires_at = if clear {
        None
    } else {
        match parse_optional_expiry(request.expires_at, "expires_at", &mut invalid) {
            Some(Some(instant)) if instant <= now => {
                invalid.push("expires_at");
                grant.expires_at
            }
            Some(other) => other,
            None => grant.expires_at,
        }
    };
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    let was_expired = support_grant_status(grant.revoked_at, grant.expires_at, now) == "EXPIRED";
    let becomes_active = support_grant_status(None, expires_at, now) == "ACTIVE";
    if was_expired && becomes_active {
        let other: Option<Uuid> = sqlx::query_scalar(queries::SUPPORT_GRANT_SELECT_ACTIVE_FOR_PAIR)
            .bind(user_id)
            .bind(grant.company_id)
            .fetch_optional(&mut *tx)
            .await?;
        if other.is_some_and(|existing| existing != grant_id) {
            return Err(Error::new(409, "SUPPORT_GRANT_ALREADY_EXISTS"));
        }
    }
    let next = GrantFields {
        mode,
        support_permissions: permissions,
        ticket_reference,
        allow_billing_override,
        expires_at,
    };
    sqlx::query(queries::SUPPORT_GRANT_UPDATE)
        .bind(grant_id)
        .bind(user_id)
        .bind(&next.mode)
        .bind(next.support_permissions.clone())
        .bind(next.ticket_reference.as_deref())
        .bind(next.allow_billing_override)
        .bind(next.expires_at)
        .execute(&mut *tx)
        .await?;
    let row: GrantByIdRow = sqlx::query_as(queries::SUPPORT_GRANT_SELECT_FOR_UPDATE)
        .bind(grant_id)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
    let response_body = grant_dto(&row, now);
    let changes = grant_changes(&grant, &next);
    record_user_event(
        &mut tx,
        UserEvent {
            action: "SUPPORT_GRANT_UPDATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: Some(CompanySnapshot {
                id: grant.company_id,
                name: &grant.company_name,
            }),
            target_user_id: target.id,
            target_email: Some(&target.email),
            target_name: None,
            summary: "Изменён грант технической поддержки",
            changed_fields: &changes,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response_body))
}

pub(crate) async fn revoke_support_grant(
    app: App,
    (user_path, grant_path): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let grant_id = parse_grant_path(&grant_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let now = fetch_now(&mut tx).await?;
    let grant: GrantByIdRow = sqlx::query_as(queries::SUPPORT_GRANT_SELECT_FOR_UPDATE)
        .bind(grant_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(grant_not_found)?;
    let target = load_user_by_id(&mut tx, user_id).await?;
    if grant.revoked_at.is_none() {
        sqlx::query(queries::SUPPORT_GRANT_REVOKE)
            .bind(grant_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        let mut changes = BTreeMap::new();
        changes.insert("status".to_owned(), "REVOKED".to_owned());
        changes.insert("revoked_at".to_owned(), now.to_rfc3339());
        record_user_event(
            &mut tx,
            UserEvent {
                action: "SUPPORT_GRANT_REVOKED",
                actor_id: who.sub,
                actor_email: &account.email,
                company: Some(CompanySnapshot {
                    id: grant.company_id,
                    name: &grant.company_name,
                }),
                target_user_id: target.id,
                target_email: Some(&target.email),
                target_name: None,
                summary: "Отозван грант технической поддержки",
                changed_fields: &changes,
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Outcome::Empty {
        code: 204,
        replayed: ReplayStatus::Original,
    })
}
