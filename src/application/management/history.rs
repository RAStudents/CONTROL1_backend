use super::{
    HistoryRow, authenticated_account, company_access, parse_company_path, parse_user_path,
    read_company, require_global_admin, validation_error,
};
use crate::application::access::TenantPermission::{AuditRead, UsersRead};
use crate::application::{Outcome, RequestContext};
use crate::domain::error::{Error, Result};
use crate::infrastructure::queries::management as queries;
use crate::infrastructure::support as api;
use crate::state::App;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const COMPANY_ENDPOINT: &str = "GET /api/v1/companies/{company_id}/users/{user_id}/history";
const VENDOR_ENDPOINT: &str = "GET /api/v1/vendor/users/{user_id}/history";

#[derive(Serialize, Deserialize)]
struct HistoryCursor {
    format_version: u8,
    key_id: String,
    endpoint_id: String,
    requester_id: Uuid,
    company_id: Option<Uuid>,
    target_user_id: Uuid,
    limit: i64,
    last_occurred_at: DateTime<Utc>,
    last_id: i64,
    issued_at_sec: i64,
}

struct HistoryQuery {
    limit: i64,
    cursor: Option<String>,
}

fn parse_query(raw: Option<&str>) -> Result<HistoryQuery> {
    let mut limit = 50;
    let mut cursor = None;
    let mut seen = std::collections::HashSet::new();
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let key = key.as_ref();
        let value = value.into_owned();
        if !seen.insert(key.to_owned()) {
            return Err(validation_error(&[match key {
                "limit" => "limit",
                _ => "cursor",
            }]));
        }
        match key {
            "limit" => {
                limit = value
                    .parse::<i64>()
                    .ok()
                    .filter(|value| (1..=100).contains(value))
                    .ok_or_else(|| validation_error(&["limit"]))?;
            }
            "cursor" => cursor = Some(value),
            _ => return Err(validation_error(&["cursor"])),
        }
    }
    Ok(HistoryQuery { limit, cursor })
}

struct HistoryCursorContext<'a> {
    app: &'a App,
    endpoint_id: &'a str,
    requester: Uuid,
    company_id: Option<Uuid>,
    target_user_id: Uuid,
    limit: i64,
}

impl HistoryCursorContext<'_> {
    fn verify(&self, raw: &str) -> Result<HistoryCursor> {
        let invalid = || Error::new(422, "INVALID_PAGINATION_CURSOR");
        let cursor: HistoryCursor = api::verify(&self.app.cursor_key, raw).ok_or_else(invalid)?;
        let now = Utc::now().timestamp();
        if cursor.format_version != 1
            || cursor.key_id != self.app.cursor_key_id
            || cursor.endpoint_id != self.endpoint_id
            || cursor.requester_id != self.requester
            || cursor.company_id != self.company_id
            || cursor.target_user_id != self.target_user_id
            || cursor.limit != self.limit
            || !(now - 3599..=now).contains(&cursor.issued_at_sec)
        {
            return Err(invalid());
        }
        Ok(cursor)
    }

    fn sign(&self, row: &HistoryRow) -> Result<String> {
        api::sign(
            &self.app.cursor_key,
            &HistoryCursor {
                format_version: 1,
                key_id: self.app.cursor_key_id.clone(),
                endpoint_id: self.endpoint_id.to_owned(),
                requester_id: self.requester,
                company_id: self.company_id,
                target_user_id: self.target_user_id,
                limit: self.limit,
                last_occurred_at: row.occurred_at,
                last_id: row.id,
                issued_at_sec: Utc::now().timestamp(),
            },
        )
    }
}

fn history_json(row: &HistoryRow) -> Value {
    json!({
        "event_id": format!("hist_{}", row.id),
        "occurred_at": row.occurred_at,
        "action": row.action,
        "actor_user_id": row.actor_user_id,
        "actor_email": row.actor_email,
        "company_id": row.company_id,
        "company_name": row.company_name,
        "target_user_id": row.target_user_id,
        "summary": row.summary,
        "changed_fields": row.changed_fields,
    })
}

async fn page_outcome(
    rows: Vec<HistoryRow>,
    cursor_context: &HistoryCursorContext<'_>,
) -> Result<Outcome> {
    let has_more = rows.len() as i64 > cursor_context.limit;
    let next_cursor = if has_more {
        rows.get(cursor_context.limit as usize - 1)
            .map(|row| cursor_context.sign(row))
            .transpose()?
    } else {
        None
    };
    let items: Vec<Value> = rows
        .iter()
        .take(cursor_context.limit as usize)
        .map(history_json)
        .collect();
    Ok(Outcome::Json(json!({
        "items": items,
        "next_cursor": next_cursor,
        "has_more": has_more,
    })))
}

pub(crate) async fn company_history(
    app: App,
    (company_path, user_path): (String, String),
    context: RequestContext,
    raw_query: Option<String>,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let target_user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let query = parse_query(raw_query.as_deref())?;
    let mut tx = app.pool.begin().await?;
    authenticated_account(&mut tx, &who).await?;
    read_company(&mut tx, company_id).await?;
    company_access(&mut tx, &who, company_id, &[UsersRead, AuditRead]).await?;
    super::load_user_by_id(&mut tx, target_user_id).await?;
    let cursor_context = HistoryCursorContext {
        app: &app,
        endpoint_id: COMPANY_ENDPOINT,
        requester: who.sub,
        company_id: Some(company_id),
        target_user_id,
        limit: query.limit,
    };
    let cursor = query
        .cursor
        .as_deref()
        .map(|raw| cursor_context.verify(raw))
        .transpose()?;
    let rows: Vec<HistoryRow> = sqlx::query_as(queries::HISTORY_SELECT_COMPANY)
        .bind(company_id)
        .bind(target_user_id)
        .bind(query.limit + 1)
        .bind(cursor.as_ref().map(|value| value.last_occurred_at))
        .bind(cursor.as_ref().map(|value| value.last_id))
        .fetch_all(&mut *tx)
        .await?;
    let outcome = page_outcome(rows, &cursor_context).await?;
    tx.commit().await?;
    Ok(outcome)
}

pub(crate) async fn vendor_history(
    app: App,
    user_path: String,
    context: RequestContext,
    raw_query: Option<String>,
) -> Result<Outcome> {
    let target_user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let query = parse_query(raw_query.as_deref())?;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    super::load_user_by_id(&mut tx, target_user_id).await?;
    let cursor_context = HistoryCursorContext {
        app: &app,
        endpoint_id: VENDOR_ENDPOINT,
        requester: who.sub,
        company_id: None,
        target_user_id,
        limit: query.limit,
    };
    let cursor = query
        .cursor
        .as_deref()
        .map(|raw| cursor_context.verify(raw))
        .transpose()?;
    let rows: Vec<HistoryRow> = sqlx::query_as(queries::HISTORY_SELECT_GLOBAL)
        .bind(target_user_id)
        .bind(query.limit + 1)
        .bind(cursor.as_ref().map(|value| value.last_occurred_at))
        .bind(cursor.as_ref().map(|value| value.last_id))
        .fetch_all(&mut *tx)
        .await?;
    let outcome = page_outcome(rows, &cursor_context).await?;
    tx.commit().await?;
    Ok(outcome)
}
