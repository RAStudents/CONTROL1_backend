use crate::application::access::AccessLock;
use crate::application::{
    Outcome, RequestContext,
    access::{self as auth, TenantPermission::AuditRead},
};
use crate::domain::audit::{self, CATALOG_TTL_SECONDS, DEFAULT_LIMIT, EventRow, MAX_LIMIT};
use crate::domain::error::{Error, Result};
use crate::domain::limits::MAX_SEQ;
use crate::infrastructure::queries::audit as queries;
use crate::infrastructure::support as api;
use crate::state::App;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use std::collections::HashSet;
use uuid::Uuid;

const EVENTS_CURSOR_ENDPOINT: &str = "GET /api/v1/companies/{company_id}/audit/events";
const OPTIONS_CURSOR_ENDPOINT: &str = "GET /api/v1/companies/{company_id}/audit/filter-options";

#[derive(Clone)]
struct AuditFilters {
    from: DateTime<Utc>,
    to_exclusive: DateTime<Utc>,
    employee_ids: Vec<String>,
    device_ids: Vec<String>,
    action_codes: Vec<String>,
}

struct OptionsQuery {
    kind: String,
    search: String,
    limit: i64,
    cursor: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterMode {
    List,
    Detail,
}

#[derive(Serialize, Deserialize)]
struct EventsCursor {
    format_version: u8,
    key_id: String,
    endpoint_id: String,
    company_id: Uuid,
    user_id: Uuid,
    filter_hash: String,
    boundary_publication: i64,
    last_occurred_at: DateTime<Utc>,
    last_event_id: String,
    issued_at_sec: i64,
}

#[derive(Serialize, Deserialize)]
struct OptionsCursor {
    format_version: u8,
    key_id: String,
    endpoint_id: String,
    company_id: Uuid,
    user_id: Uuid,
    kind: String,
    search: String,
    revision_id: String,
    last_label_norm: String,
    last_id: String,
    issued_at_sec: i64,
}

#[derive(FromRow)]
struct ListedEvent {
    event_id: String,
    occurred_at: DateTime<Utc>,
    action_code: String,
    actor_type: String,
    actor_id: Option<String>,
    actor_name: Option<String>,
}

#[derive(FromRow)]
struct DetailedEvent {
    event_id: String,
    occurred_at: DateTime<Utc>,
    action_code: String,
    actor_type: String,
    actor_id: Option<String>,
    actor_name: Option<String>,
    target_type: Option<String>,
    target_id: Option<String>,
    target_name: Option<String>,
    details: Value,
}

#[derive(FromRow)]
struct CatalogItem {
    id: String,
    label: String,
    secondary_label: Option<String>,
    status: Option<String>,
    label_norm: String,
}

fn validation_error(fields: Vec<String>) -> Error {
    let mut fields = fields;
    fields.sort();
    fields.dedup();
    Error::new(422, "VALIDATION_ERROR").details(json!({"invalid_fields": fields}))
}

fn invalid_cursor() -> Error {
    Error::new(422, "INVALID_PAGINATION_CURSOR")
}

fn parse_company(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| Error::missing())
}

fn parse_limit(value: &str, invalid: &mut Vec<String>) -> i64 {
    let parsed = (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse::<i64>().ok())
        .flatten()
        .filter(|limit| (1..=MAX_LIMIT).contains(limit));
    match parsed {
        Some(limit) => limit,
        None => {
            invalid.push("limit".to_owned());
            DEFAULT_LIMIT
        }
    }
}

fn parse_filters(
    raw: Option<&str>,
    mode: FilterMode,
) -> Result<(AuditFilters, i64, Option<String>)> {
    let mut from = None;
    let mut to_exclusive = None;
    let mut employee_ids = Vec::new();
    let mut device_ids = Vec::new();
    let mut action_codes = Vec::new();
    let mut limit = DEFAULT_LIMIT;
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut invalid = Vec::new();

    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let key = key.as_ref();
        let value = value.into_owned();
        match key {
            "from" | "to_exclusive" => {
                if !seen.insert(key.to_owned()) {
                    invalid.push(key.to_owned());
                    continue;
                }
                match value.parse::<DateTime<Utc>>() {
                    Ok(moment) if key == "from" => from = Some(moment),
                    Ok(moment) => to_exclusive = Some(moment),
                    Err(_) => invalid.push(key.to_owned()),
                }
            }
            "employee_ids" | "device_ids" | "action_codes" => {
                if value.is_empty() || value.contains('\0') || value.chars().count() > 256 {
                    invalid.push(key.to_owned());
                }
                match key {
                    "employee_ids" => employee_ids.push(value),
                    "device_ids" => device_ids.push(value),
                    _ => action_codes.push(value),
                }
            }
            "limit" if mode == FilterMode::List => {
                if !seen.insert(key.to_owned()) {
                    invalid.push(key.to_owned());
                    continue;
                }
                limit = parse_limit(&value, &mut invalid);
            }
            "cursor" if mode == FilterMode::List => {
                if !seen.insert(key.to_owned()) {
                    invalid.push(key.to_owned());
                    continue;
                }
                cursor = Some(value);
            }
            "limit" | "cursor" => {}
            _ => invalid.push(key.to_owned()),
        }
    }
    if from.is_none() {
        invalid.push("from".to_owned());
    }
    if to_exclusive.is_none() {
        invalid.push("to_exclusive".to_owned());
    }
    if let (Some(start), Some(end)) = (from, to_exclusive)
        && end <= start
    {
        invalid.extend(["from".to_owned(), "to_exclusive".to_owned()]);
    }
    if !invalid.is_empty() {
        return Err(validation_error(invalid));
    }
    let from = from.ok_or_else(Error::internal)?;
    let to_exclusive = to_exclusive.ok_or_else(Error::internal)?;
    for values in [&mut employee_ids, &mut device_ids, &mut action_codes] {
        values.sort();
        values.dedup();
    }
    Ok((
        AuditFilters {
            from,
            to_exclusive,
            employee_ids,
            device_ids,
            action_codes,
        },
        limit,
        cursor,
    ))
}

fn normalize_search(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn parse_options(raw: Option<&str>) -> Result<OptionsQuery> {
    let mut kind = None;
    let mut search = String::new();
    let mut has_q = false;
    let mut has_limit = false;
    let mut limit = DEFAULT_LIMIT;
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut invalid = Vec::new();

    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let key = key.as_ref();
        let value = value.into_owned();
        match key {
            "kind" => {
                if !seen.insert(key.to_owned()) {
                    invalid.push(key.to_owned());
                    continue;
                }
                kind = Some(value);
            }
            "q" => {
                has_q = true;
                if !seen.insert(key.to_owned()) {
                    invalid.push(key.to_owned());
                    continue;
                }
                if value.contains('\0') || value.chars().count() > 256 {
                    invalid.push(key.to_owned());
                } else {
                    search = normalize_search(&value);
                }
            }
            "limit" => {
                has_limit = true;
                if !seen.insert(key.to_owned()) {
                    invalid.push(key.to_owned());
                    continue;
                }
                limit = parse_limit(&value, &mut invalid);
            }
            "cursor" => {
                if !seen.insert(key.to_owned()) {
                    invalid.push(key.to_owned());
                    continue;
                }
                cursor = Some(value);
            }
            _ => invalid.push(key.to_owned()),
        }
    }
    let valid_kind = matches!(kind.as_deref(), Some("employees" | "devices" | "actions"));
    if !valid_kind {
        invalid.push("kind".to_owned());
    }
    if kind.as_deref() == Some("actions") && (has_q || has_limit || cursor.is_some()) {
        if has_q {
            invalid.push("q".to_owned());
        }
        if has_limit {
            invalid.push("limit".to_owned());
        }
        if cursor.is_some() {
            invalid.push("cursor".to_owned());
        }
    }
    if !invalid.is_empty() {
        return Err(validation_error(invalid));
    }
    Ok(OptionsQuery {
        kind: kind.ok_or_else(Error::internal)?,
        search,
        limit,
        cursor,
    })
}

fn filters_hash(company: Uuid, filters: &AuditFilters) -> Result<String> {
    Ok(api::sha(api::canonical(&json!({
        "company_id": company,
        "from": filters.from,
        "to_exclusive": filters.to_exclusive,
        "employee_ids": filters.employee_ids,
        "device_ids": filters.device_ids,
        "action_codes": filters.action_codes,
    }))?))
}

fn verify_events_cursor(
    app: &App,
    raw: &str,
    company: Uuid,
    user: Uuid,
    filter_hash: &str,
) -> Result<EventsCursor> {
    let token: EventsCursor = api::verify(&app.cursor_key, raw).ok_or_else(invalid_cursor)?;
    let now = Utc::now().timestamp();
    if token.format_version != 1
        || token.key_id != app.cursor_key_id
        || token.endpoint_id != EVENTS_CURSOR_ENDPOINT
        || token.company_id != company
        || token.user_id != user
        || token.filter_hash != filter_hash
        || !(0..=MAX_SEQ).contains(&token.boundary_publication)
        || token.last_event_id.is_empty()
        || token.issued_at_sec > now + 5
    {
        return Err(invalid_cursor());
    }
    Ok(token)
}

fn verify_options_cursor(
    app: &App,
    raw: &str,
    company: Uuid,
    user: Uuid,
    query: &OptionsQuery,
) -> Result<OptionsCursor> {
    let token: OptionsCursor = api::verify(&app.cursor_key, raw).ok_or_else(invalid_cursor)?;
    let now = Utc::now().timestamp();
    if token.format_version != 1
        || token.key_id != app.cursor_key_id
        || token.endpoint_id != OPTIONS_CURSOR_ENDPOINT
        || token.company_id != company
        || token.user_id != user
        || token.kind != query.kind
        || token.search != query.search
        || token.revision_id.is_empty()
        || token.last_id.is_empty()
        || token.issued_at_sec > now + 5
        || now.saturating_sub(token.issued_at_sec) >= CATALOG_TTL_SECONDS
    {
        return Err(invalid_cursor());
    }
    Ok(token)
}

async fn require_access(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    who: &crate::domain::access::Identity,
    company: Uuid,
) -> Result<()> {
    auth::access(tx, who, company, AccessLock::Shared)
        .await?
        .require(&[AuditRead])
}

pub(crate) async fn events(
    app: App,
    company: String,
    context: RequestContext,
    raw: Option<String>,
) -> Result<Outcome> {
    let who = context.identity;
    let company = parse_company(&company)?;
    let mut tx = app.pool.begin().await?;
    require_access(&mut tx, &who, company).await?;
    let (filters, limit, cursor) = parse_filters(raw.as_deref(), FilterMode::List)?;
    let hash = filters_hash(company, &filters)?;
    let (boundary, last_occurred_at, last_event_id) = if let Some(raw) = cursor.as_deref() {
        let token = verify_events_cursor(&app, raw, company, who.sub, &hash)?;
        (
            token.boundary_publication,
            Some(token.last_occurred_at),
            Some(token.last_event_id),
        )
    } else {
        let boundary: i64 = sqlx::query_scalar(queries::SELECT_BOUNDARY)
            .bind(company)
            .fetch_one(&mut *tx)
            .await?;
        (boundary, None, None)
    };
    let mut rows: Vec<ListedEvent> = sqlx::query_as(queries::LIST_EVENTS)
        .bind(company)
        .bind(boundary)
        .bind(filters.from)
        .bind(filters.to_exclusive)
        .bind(&filters.employee_ids)
        .bind(&filters.device_ids)
        .bind(&filters.action_codes)
        .bind(last_occurred_at)
        .bind(last_event_id.as_deref())
        .bind(limit + 1)
        .fetch_all(&mut *tx)
        .await?;
    let has_any: bool = sqlx::query_scalar(queries::SELECT_HAS_ANY)
        .bind(company)
        .bind(boundary)
        .fetch_one(&mut *tx)
        .await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next_cursor = if more {
        let last = rows.last().ok_or_else(Error::internal)?;
        Some(api::sign(
            &app.cursor_key,
            &EventsCursor {
                format_version: 1,
                key_id: app.cursor_key_id.clone(),
                endpoint_id: EVENTS_CURSOR_ENDPOINT.to_owned(),
                company_id: company,
                user_id: who.sub,
                filter_hash: hash,
                boundary_publication: boundary,
                last_occurred_at: last.occurred_at,
                last_event_id: last.event_id.clone(),
                issued_at_sec: Utc::now().timestamp(),
            },
        )?)
    } else {
        None
    };
    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            audit::list_event(&EventRow {
                event_id: &row.event_id,
                occurred_at: row.occurred_at,
                action_code: &row.action_code,
                actor_type: &row.actor_type,
                actor_id: row.actor_id.as_deref(),
                actor_name: row.actor_name.as_deref(),
            })
        })
        .collect();
    tx.commit().await?;
    Ok(Outcome::Json(json!({
        "items": items,
        "next_cursor": next_cursor,
        "has_any_events": has_any,
    })))
}

pub(crate) async fn details(
    app: App,
    (company, event_id): (String, String),
    context: RequestContext,
    raw: Option<String>,
) -> Result<Outcome> {
    let who = context.identity;
    let company = parse_company(&company)?;
    let mut tx = app.pool.begin().await?;
    require_access(&mut tx, &who, company).await?;
    let (filters, _, _) = parse_filters(raw.as_deref(), FilterMode::Detail)?;
    let row: Option<DetailedEvent> = sqlx::query_as(queries::DETAIL_EVENT)
        .bind(company)
        .bind(&event_id)
        .bind(filters.from)
        .bind(filters.to_exclusive)
        .bind(&filters.employee_ids)
        .bind(&filters.device_ids)
        .bind(&filters.action_codes)
        .fetch_optional(&mut *tx)
        .await?;
    let row = row.ok_or_else(Error::missing)?;
    let dto = audit::detail_event(
        &EventRow {
            event_id: &row.event_id,
            occurred_at: row.occurred_at,
            action_code: &row.action_code,
            actor_type: &row.actor_type,
            actor_id: row.actor_id.as_deref(),
            actor_name: row.actor_name.as_deref(),
        },
        row.target_type.as_deref(),
        row.target_id.as_deref(),
        row.target_name.as_deref(),
        &row.details,
    );
    tx.commit().await?;
    Ok(Outcome::Json(dto))
}

pub(crate) async fn filter_options(
    app: App,
    company: String,
    context: RequestContext,
    raw: Option<String>,
) -> Result<Outcome> {
    let who = context.identity;
    let company = parse_company(&company)?;
    let mut tx = app.pool.begin().await?;
    require_access(&mut tx, &who, company).await?;
    let query = parse_options(raw.as_deref())?;
    if query.kind == "actions" {
        tx.commit().await?;
        return Ok(Outcome::Json(audit::action_catalog()));
    }
    let (revision_id, issued_at_sec, last) = if let Some(raw_cursor) = query.cursor.as_deref() {
        let token = verify_options_cursor(&app, raw_cursor, company, who.sub, &query)?;
        let expired: Option<bool> = sqlx::query_scalar(queries::SELECT_CATALOG_REVISION_EXPIRED)
            .bind(&token.revision_id)
            .bind(company)
            .bind(&query.kind)
            .bind(&query.search)
            .fetch_optional(&mut *tx)
            .await?;
        if expired != Some(false) {
            return Err(invalid_cursor());
        }
        (
            token.revision_id,
            token.issued_at_sec,
            Some((token.last_label_norm, token.last_id)),
        )
    } else {
        let revision_id = format!("audrev_{}", Uuid::new_v4().simple());
        sqlx::query(queries::INSERT_CATALOG_REVISION)
            .bind(&revision_id)
            .bind(company)
            .bind(&query.kind)
            .bind(&query.search)
            .execute(&mut *tx)
            .await?;
        let materialize = if query.kind == "employees" {
            queries::MATERIALIZE_EMPLOYEES
        } else {
            queries::MATERIALIZE_DEVICES
        };
        sqlx::query(materialize)
            .bind(company)
            .bind(&revision_id)
            .execute(&mut *tx)
            .await?;
        (revision_id, Utc::now().timestamp(), None)
    };
    let last_label = last.as_ref().map(|(label, _)| label.as_str());
    let last_id = last.as_ref().map(|(_, id)| id.as_str());
    let mut rows: Vec<CatalogItem> = sqlx::query_as(queries::SELECT_CATALOG_PAGE)
        .bind(&revision_id)
        .bind(&query.search)
        .bind(last_label)
        .bind(last_id)
        .bind(query.limit + 1)
        .fetch_all(&mut *tx)
        .await?;
    let more = rows.len() as i64 > query.limit;
    rows.truncate(query.limit as usize);
    let next_cursor = if more {
        let last = rows.last().ok_or_else(Error::internal)?;
        Some(api::sign(
            &app.cursor_key,
            &OptionsCursor {
                format_version: 1,
                key_id: app.cursor_key_id.clone(),
                endpoint_id: OPTIONS_CURSOR_ENDPOINT.to_owned(),
                company_id: company,
                user_id: who.sub,
                kind: query.kind.clone(),
                search: query.search.clone(),
                revision_id: revision_id.clone(),
                last_label_norm: last.label_norm.clone(),
                last_id: last.id.clone(),
                issued_at_sec,
            },
        )?)
    } else {
        None
    };
    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.id,
                "label": row.label,
                "secondary_label": row.secondary_label,
                "status": row.status,
            })
        })
        .collect();
    tx.commit().await?;
    Ok(Outcome::Json(json!({
        "items": items,
        "next_cursor": next_cursor,
    })))
}
