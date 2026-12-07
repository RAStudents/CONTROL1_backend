use super::{
    CompanyEvent, IdempotencyKey, UserEvent, account_frozen_target, all_tenant_permissions,
    authenticated_account, card_by_id, card_json, enqueue_credentials, ensure_dashboard_permission,
    ensure_global_permission, fetch_now, find_saved_idempotency, idempotency_key,
    insert_pending_account, load_user_by_email_for_update, lock_company, lock_idempotency,
    parse_company_path, record_company_audit, record_user_event, request_hash, saved_outcome,
    state_conflict, store_idempotency, validation_error,
};
use crate::application::{CachePolicy, Outcome, ReplayStatus, RequestContext};
use crate::domain::error::{Error, Result};
use crate::domain::management::{
    ACCOUNT_CREATED_EVENT, COMPANY_RESTRICTION_TYPES, is_expired, local_today, normalize_email,
    parse_local_date, parse_timezone, timezone_or_utc,
};
use crate::infrastructure::queries::management as queries;
use crate::infrastructure::support as api;
use crate::state::App;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const CREATE_ENDPOINT: &str = "POST /api/v1/vendor/companies";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCompanyRequest {
    name: Option<String>,
    business_timezone: Option<String>,
    max_employees: Option<i64>,
    expires_at: Option<String>,
    responsible_email: Option<String>,
    responsible_full_name: Option<String>,
    responsible_position: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCompanyRequest {
    name: Option<String>,
    business_timezone: Option<String>,
    max_employees: Option<i64>,
    expires_at: Option<String>,
    clear_expires_at: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FreezeCompanyRequest {
    #[serde(rename = "type")]
    restriction_type: Option<String>,
    reason: Option<String>,
    until_at: Option<String>,
    support_contact: Option<String>,
}

struct NormalizedCreate {
    name: String,
    business_timezone: String,
    max_employees: i32,
    expires_at: Option<NaiveDate>,
    responsible_email: String,
    responsible_full_name: String,
    responsible_position: Option<String>,
}

#[derive(Clone, Copy)]
enum TextRequirement {
    Required,
    Optional,
}

fn optional_text(
    raw: Option<String>,
    requirement: TextRequirement,
    max_chars: usize,
    field: &'static str,
    invalid: &mut Vec<&'static str>,
) -> Option<String> {
    let is_required = matches!(requirement, TextRequirement::Required);
    match raw {
        None => {
            if is_required {
                invalid.push(field);
            }
            None
        }
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                if is_required {
                    invalid.push(field);
                }
                None
            } else if trimmed.chars().count() > max_chars {
                invalid.push(field);
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    }
}

fn normalize_create(request: CreateCompanyRequest, now: DateTime<Utc>) -> Result<NormalizedCreate> {
    let mut invalid = Vec::new();
    let name = optional_text(
        request.name,
        TextRequirement::Required,
        200,
        "name",
        &mut invalid,
    );
    let timezone_text = optional_text(
        request.business_timezone,
        TextRequirement::Required,
        100,
        "business_timezone",
        &mut invalid,
    );
    let timezone = timezone_text.as_deref().and_then(parse_timezone);
    if timezone_text.is_some() && timezone.is_none() {
        invalid.push("business_timezone");
    }
    let max_employees = match request.max_employees {
        Some(value) if (1..=1_000_000).contains(&value) => Some(i32::try_from(value).unwrap_or(1)),
        _ => {
            invalid.push("max_employees");
            None
        }
    };
    let expires_at = match request.expires_at {
        None => None,
        Some(raw) => match parse_local_date(raw.trim()) {
            Some(date) => {
                if let Some(zone) = timezone {
                    let today = local_today(zone, now);
                    if date < today {
                        invalid.push("expires_at");
                    }
                }
                Some(date)
            }
            None => {
                invalid.push("expires_at");
                None
            }
        },
    };
    let responsible_email = match request.responsible_email {
        Some(raw) => match normalize_email(&raw) {
            Some(email) => Some(email),
            None => {
                invalid.push("responsible_email");
                None
            }
        },
        None => {
            invalid.push("responsible_email");
            None
        }
    };
    let responsible_full_name = optional_text(
        request.responsible_full_name,
        TextRequirement::Required,
        200,
        "responsible_full_name",
        &mut invalid,
    );
    let responsible_position = optional_text(
        request.responsible_position,
        TextRequirement::Optional,
        200,
        "responsible_position",
        &mut invalid,
    );
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    Ok(NormalizedCreate {
        name: name.ok_or_else(Error::internal)?,
        business_timezone: timezone_text.ok_or_else(Error::internal)?,
        max_employees: max_employees.ok_or_else(Error::internal)?,
        expires_at,
        responsible_email: responsible_email.ok_or_else(Error::internal)?,
        responsible_full_name: responsible_full_name.ok_or_else(Error::internal)?,
        responsible_position,
    })
}

fn dashboard_tag(
    cards: &[super::CardRow],
    companies: &[Value],
    now: DateTime<Utc>,
) -> Result<String> {
    let local_dates: BTreeMap<Uuid, String> = cards
        .iter()
        .map(|card| {
            (
                card.id,
                local_today(timezone_or_utc(&card.business_timezone), now).to_string(),
            )
        })
        .collect();
    let source = json!({"companies": companies, "local_dates": local_dates});
    Ok(format!("\"{}\"", api::sha(api::canonical(&source)?)))
}

pub(crate) async fn dashboard(app: App, context: RequestContext) -> Result<Outcome> {
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    ensure_dashboard_permission(&account)?;
    let now = fetch_now(&mut tx).await?;
    let cards: Vec<super::CardRow> = sqlx::query_as(queries::COMPANY_CARD_ALL)
        .fetch_all(&mut *tx)
        .await?;
    let companies: Vec<Value> = cards.iter().map(card_json).collect();
    let tag = dashboard_tag(&cards, &companies, now)?;
    tx.commit().await?;
    Ok(Outcome::cached(
        &tag,
        json!({"server_time": now, "companies": companies}),
        CachePolicy::Conditional,
    ))
}

pub(crate) async fn create(
    app: App,
    context: RequestContext,
    body: Result<CreateCompanyRequest>,
) -> Result<Outcome> {
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    ensure_global_permission(&account, "COMPANIES_CREATE")?;
    let key = idempotency_key(&context)?;
    let request = body?;
    let now = fetch_now(&mut tx).await?;
    let normalized = normalize_create(request, now)?;
    let hash_value = json!({
        "name": normalized.name,
        "business_timezone": normalized.business_timezone,
        "max_employees": normalized.max_employees,
        "expires_at": normalized.expires_at,
        "responsible_email": normalized.responsible_email,
        "responsible_full_name": normalized.responsible_full_name,
        "responsible_position": normalized.responsible_position,
    });
    let hash = request_hash(CREATE_ENDPOINT, "", &hash_value)?;
    let idempotency = IdempotencyKey::new(who.sub, "global", CREATE_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }

    let company_id = Uuid::new_v4();
    sqlx::query(queries::COMPANY_INSERT)
        .bind(company_id)
        .bind(&normalized.name)
        .bind(&normalized.business_timezone)
        .bind(normalized.max_employees)
        .bind(normalized.expires_at)
        .execute(&mut *tx)
        .await?;
    let existing = load_user_by_email_for_update(&mut tx, &normalized.responsible_email).await?;
    let (target_id, created_new) = if let Some(user) = existing {
        if user.frozen {
            return Err(account_frozen_target(&user));
        }
        (user.id, false)
    } else {
        let candidate = Uuid::new_v4();
        let inserted =
            insert_pending_account(&mut tx, candidate, &normalized.responsible_email, None, &[])
                .await?;
        if inserted {
            (candidate, true)
        } else {
            let user = load_user_by_email_for_update(&mut tx, &normalized.responsible_email)
                .await?
                .ok_or_else(Error::internal)?;
            if user.frozen {
                return Err(account_frozen_target(&user));
            }
            (user.id, false)
        }
    };
    let permissions = all_tenant_permissions();
    sqlx::query(queries::MEMBERSHIP_INSERT)
        .bind(target_id)
        .bind(company_id)
        .bind(permissions.clone())
        .bind(&normalized.responsible_full_name)
        .bind(normalized.responsible_position.as_deref())
        .bind(None::<NaiveDate>)
        .execute(&mut *tx)
        .await?;
    if created_new {
        enqueue_credentials(
            &mut tx,
            target_id,
            &normalized.responsible_email,
            ACCOUNT_CREATED_EVENT,
        )
        .await?;
    }
    let card = card_by_id(&mut tx, company_id).await?;
    let response_body = card_json(&card);
    let mut company_changes = BTreeMap::new();
    company_changes.insert("name".to_owned(), normalized.name.clone());
    company_changes.insert(
        "business_timezone".to_owned(),
        normalized.business_timezone.clone(),
    );
    company_changes.insert(
        "max_employees".to_owned(),
        normalized.max_employees.to_string(),
    );
    company_changes.insert(
        "expires_at".to_owned(),
        normalized
            .expires_at
            .map_or_else(|| "null".to_owned(), |date| date.to_string()),
    );
    record_company_audit(
        &mut tx,
        CompanyEvent {
            action: "COMPANY_CREATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company_id,
            company_name: &normalized.name,
            target_user_id: Some(target_id),
            summary: "Создана компания",
            changed_fields: &company_changes,
        },
    )
    .await?;
    let mut membership_changes = BTreeMap::new();
    membership_changes.insert(
        "full_name".to_owned(),
        normalized.responsible_full_name.clone(),
    );
    membership_changes.insert("tenant_permissions".to_owned(), permissions.join(","));
    membership_changes.insert("outcome".to_owned(), "CREATED_NEW".to_owned());
    record_user_event(
        &mut tx,
        UserEvent {
            action: "MEMBERSHIP_CREATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: Some(super::CompanySnapshot {
                id: company_id,
                name: &normalized.name,
            }),
            target_user_id: target_id,
            target_email: Some(&normalized.responsible_email),
            target_name: Some(&normalized.responsible_full_name),
            summary: "Создано членство пользователя в компании",
            changed_fields: &membership_changes,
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

fn normalize_update_text(
    raw: Option<String>,
    max_chars: usize,
    field: &'static str,
    invalid: &mut Vec<&'static str>,
) -> Option<String> {
    raw.map(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.chars().count() > max_chars {
            invalid.push(field);
            trimmed.to_owned()
        } else {
            trimmed.to_owned()
        }
    })
}

pub(crate) async fn update(
    app: App,
    company_path: String,
    context: RequestContext,
    body: Result<UpdateCompanyRequest>,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    ensure_global_permission(&account, "COMPANIES_UPDATE")?;
    let request = body?;
    let now = fetch_now(&mut tx).await?;
    let company = lock_company(&mut tx, company_id).await?;
    let mut invalid = Vec::new();
    let name = normalize_update_text(request.name, 200, "name", &mut invalid);
    let timezone = match request.business_timezone {
        None => Some(company.business_timezone.clone()),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > 100
                || parse_timezone(trimmed).is_none()
            {
                invalid.push("business_timezone");
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    let max_employees = match request.max_employees {
        None => Some(company.max_employees),
        Some(value) if (1..=1_000_000).contains(&value) => i32::try_from(value).ok(),
        Some(_) => {
            invalid.push("max_employees");
            None
        }
    };
    let clear = request.clear_expires_at.unwrap_or(false);
    if clear && request.expires_at.is_some() {
        invalid.push("expires_at");
    }
    let new_expires = if clear {
        None
    } else if let Some(raw) = request.expires_at {
        match parse_local_date(raw.trim()) {
            Some(date) => {
                if let Some(zone) = timezone.as_deref().and_then(parse_timezone)
                    && Some(date) != company.expires_at
                    && date < local_today(zone, now)
                {
                    invalid.push("expires_at");
                }
                Some(date)
            }
            None => {
                invalid.push("expires_at");
                None
            }
        }
    } else {
        company.expires_at
    };
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    let name = name.unwrap_or_else(|| company.name.clone());
    let business_timezone = timezone.unwrap_or_else(|| company.business_timezone.clone());
    let max_employees = max_employees.unwrap_or(company.max_employees);
    let expiry_changed = new_expires != company.expires_at;
    let today_new = local_today(timezone_or_utc(&business_timezone), now);
    let mut restriction = company.restriction.clone();
    let mut restriction_details = company.restriction_details.clone();
    if restriction.as_deref() == Some("BILLING_DEBT")
        && expiry_changed
        && !is_expired(new_expires, today_new)
    {
        restriction = None;
        restriction_details = None;
    }
    sqlx::query(queries::COMPANY_UPDATE)
        .bind(company_id)
        .bind(&name)
        .bind(&business_timezone)
        .bind(max_employees)
        .bind(new_expires)
        .bind(restriction.as_deref())
        .bind(restriction_details.as_ref())
        .execute(&mut *tx)
        .await?;
    let card = card_by_id(&mut tx, company_id).await?;
    let response_body = card_json(&card);
    let changes = changed_company_fields(
        &company,
        &CompanyUpdateFields {
            name: &name,
            business_timezone: &business_timezone,
            max_employees,
            expires_at: new_expires,
            restriction: restriction.as_deref(),
        },
    );
    record_company_audit(
        &mut tx,
        CompanyEvent {
            action: "COMPANY_UPDATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company_id,
            company_name: &name,
            target_user_id: None,
            summary: "Изменены параметры компании",
            changed_fields: &changes,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response_body))
}

struct CompanyUpdateFields<'a> {
    name: &'a str,
    business_timezone: &'a str,
    max_employees: i32,
    expires_at: Option<NaiveDate>,
    restriction: Option<&'a str>,
}

fn changed_company_fields(
    old: &super::CompanyRow,
    update: &CompanyUpdateFields<'_>,
) -> BTreeMap<String, String> {
    let mut changes = BTreeMap::new();
    if old.name != update.name {
        changes.insert("name".to_owned(), update.name.to_owned());
    }
    if old.business_timezone != update.business_timezone {
        changes.insert(
            "business_timezone".to_owned(),
            update.business_timezone.to_owned(),
        );
    }
    if old.max_employees != update.max_employees {
        changes.insert("max_employees".to_owned(), update.max_employees.to_string());
    }
    if old.expires_at != update.expires_at {
        changes.insert(
            "expires_at".to_owned(),
            update
                .expires_at
                .map_or_else(|| "null".to_owned(), |date| date.to_string()),
        );
    }
    if old.restriction.as_deref() != update.restriction {
        changes.insert(
            "restriction".to_owned(),
            update.restriction.unwrap_or("null").to_owned(),
        );
    }
    changes
}

pub(crate) async fn freeze(
    app: App,
    company_path: String,
    context: RequestContext,
    body: Result<FreezeCompanyRequest>,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    ensure_global_permission(&account, "COMPANIES_FREEZE")?;
    let request = body?;
    let now = fetch_now(&mut tx).await?;
    let company = lock_company(&mut tx, company_id).await?;
    let mut invalid = Vec::new();
    let kind = request.restriction_type.unwrap_or_default();
    if !COMPANY_RESTRICTION_TYPES.contains(&kind.as_str()) {
        invalid.push("type");
    }
    let reason = optional_text(
        request.reason,
        TextRequirement::Required,
        2000,
        "reason",
        &mut invalid,
    );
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
    let support_contact = optional_text(
        request.support_contact,
        TextRequirement::Optional,
        320,
        "support_contact",
        &mut invalid,
    );
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    let reason = reason.ok_or_else(Error::internal)?;
    let details = json!({
        "reason": reason,
        "restricted_at": now,
        "until_at": until_at,
        "support_contact": support_contact,
    });
    sqlx::query(queries::COMPANY_FREEZE)
        .bind(company_id)
        .bind(&kind)
        .bind(&details)
        .execute(&mut *tx)
        .await?;
    let card = card_by_id(&mut tx, company_id).await?;
    let response_body = card_json(&card);
    let mut changes = BTreeMap::new();
    changes.insert("restriction".to_owned(), kind.clone());
    changes.insert("reason".to_owned(), reason);
    record_company_audit(
        &mut tx,
        CompanyEvent {
            action: "COMPANY_FROZEN",
            actor_id: who.sub,
            actor_email: &account.email,
            company_id,
            company_name: &company.name,
            target_user_id: None,
            summary: "Компания заморожена",
            changed_fields: &changes,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response_body))
}

pub(crate) async fn unfreeze(
    app: App,
    company_path: String,
    context: RequestContext,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    ensure_global_permission(&account, "COMPANIES_FREEZE")?;
    let now = fetch_now(&mut tx).await?;
    let company = lock_company(&mut tx, company_id).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    if is_expired(company.expires_at, today) {
        return Err(state_conflict());
    }
    if company.restriction.is_some() {
        sqlx::query(queries::COMPANY_UNFREEZE)
            .bind(company_id)
            .execute(&mut *tx)
            .await?;
        let mut changes = BTreeMap::new();
        changes.insert("restriction".to_owned(), "null".to_owned());
        record_company_audit(
            &mut tx,
            CompanyEvent {
                action: "COMPANY_UNFROZEN",
                actor_id: who.sub,
                actor_email: &account.email,
                company_id,
                company_name: &company.name,
                target_user_id: None,
                summary: "Компания разморожена",
                changed_fields: &changes,
            },
        )
        .await?;
    }
    let card = card_by_id(&mut tx, company_id).await?;
    let response_body = card_json(&card);
    tx.commit().await?;
    Ok(Outcome::Json(response_body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: Uuid, timezone: &str) -> super::super::CardRow {
        super::super::CardRow {
            id,
            name: "Company".to_owned(),
            business_timezone: timezone.to_owned(),
            max_employees: 10,
            expires_at: None,
            restriction: None,
            restriction_details: None,
            local_today: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            active_employees_count: 1,
            error_count: 0,
            warning_count: 0,
            unknown_count: 0,
            online_ok_count: 1,
        }
    }

    #[test]
    fn dashboard_etag_tracks_each_company_local_date() {
        let id = Uuid::from_u128(1);
        let cards = vec![card(id, "Europe/Moscow")];
        let companies = vec![json!({"id": id, "name": "Company"})];
        let parse = |value: &str| {
            DateTime::parse_from_rfc3339(value)
                .unwrap()
                .with_timezone(&Utc)
        };
        let same_local_day =
            dashboard_tag(&cards, &companies, parse("2026-12-19T12:00:00Z")).unwrap();
        let same_local_day_later =
            dashboard_tag(&cards, &companies, parse("2026-12-19T20:59:59Z")).unwrap();
        assert_eq!(same_local_day, same_local_day_later);
        let next_local_day =
            dashboard_tag(&cards, &companies, parse("2026-12-19T21:00:00Z")).unwrap();
        assert_ne!(same_local_day, next_local_day);
    }
}
