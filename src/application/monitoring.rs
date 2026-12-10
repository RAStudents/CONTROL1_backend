use crate::application::access::{
    self as auth, AccessLock, Identity, TenantPermission, TenantPermission::DevicesRead,
};
use crate::application::{Outcome, RequestContext};
use crate::domain::error::{Error, Result};
use crate::domain::monitoring::{DeviceSnapshot, Health, Performance, validation_error};
use crate::infrastructure::queries::monitoring as queries;
use crate::state::App;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use std::collections::BTreeMap;
use uuid::Uuid;

const DEFAULT_WINDOW_MINUTES: i64 = 1_440;
const MAX_WINDOW_MINUTES: i64 = 10_080;
const TELEMETRY_LIMIT: i64 = 720;
const EVENT_LIMIT: i64 = 100;

#[derive(sqlx::FromRow)]
struct TelemetryRow {
    captured_at: DateTime<Utc>,
    health: Value,
    performance: Option<Value>,
}

#[derive(sqlx::FromRow)]
struct EventRow {
    id: String,
    code: String,
    occurred_at: DateTime<Utc>,
    device_snapshot: Option<Value>,
    performance: Option<Value>,
}

#[derive(sqlx::FromRow)]
struct ThresholdRow {
    metric_path: String,
    warning_at: Option<f64>,
    critical_at: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
struct ThresholdDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    warning_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    critical_at: Option<f64>,
}

fn parse_company(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| Error::missing())
}

fn parse_window_minutes(raw: Option<&str>) -> Result<i64> {
    let mut window = DEFAULT_WINDOW_MINUTES;
    let mut seen_window = false;
    let mut invalid = Vec::new();
    if let Some(raw) = raw {
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            if key == "window_minutes" {
                if seen_window {
                    invalid.push("window_minutes".to_owned());
                }
                seen_window = true;
                let parsed = (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
                    .then(|| value.parse::<i64>().ok())
                    .flatten()
                    .filter(|minutes| (1..=MAX_WINDOW_MINUTES).contains(minutes));
                match parsed {
                    Some(minutes) => window = minutes,
                    None => invalid.push("window_minutes".to_owned()),
                }
            } else {
                invalid.push(key.into_owned());
            }
        }
    }
    if invalid.is_empty() {
        Ok(window)
    } else {
        Err(validation_error(invalid))
    }
}

async fn authorize(
    conn: &mut PgConnection,
    who: &Identity,
    company: Uuid,
    permissions: &[TenantPermission],
) -> Result<()> {
    match auth::access(conn, who, company, AccessLock::Shared)
        .await
        .and_then(|access| access.require(permissions))
    {
        Ok(()) => Ok(()),
        Err(error) if error.details.get("restriction").is_some() => Err(error),
        Err(error) if error.code == "COMPANY_RESTRICTED" => {
            if let Some(restriction) = company_restriction(conn, company).await? {
                Err(error.details(json!({"restriction": restriction})))
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

async fn company_restriction(conn: &mut PgConnection, company: Uuid) -> Result<Option<Value>> {
    let row: Option<(Option<String>, Option<Value>)> =
        sqlx::query_as(queries::RESTRICTION_SELECT_COMPANIES)
            .bind(company)
            .fetch_optional(conn)
            .await?;
    let Some((Some(kind), details)) = row else {
        return Ok(None);
    };
    let mut restriction = Map::new();
    restriction.insert("type".to_owned(), Value::String(kind));
    if let Some(Value::Object(details)) = details {
        for key in ["reason", "restricted_at", "until_at", "support_contact"] {
            if let Some(value) = details.get(key) {
                restriction.insert(key.to_owned(), value.clone());
            }
        }
    }
    Ok(Some(Value::Object(restriction)))
}

async fn ensure_device(conn: &mut PgConnection, company: Uuid, device: &str) -> Result<()> {
    let found: Option<i32> = sqlx::query_scalar(queries::MONITORING_SELECT_DEVICE)
        .bind(company)
        .bind(device)
        .fetch_optional(conn)
        .await?;
    if found.is_none() {
        return Err(Error::missing());
    }
    Ok(())
}

async fn load_thresholds(
    conn: &mut PgConnection,
    company: Uuid,
    device: &str,
) -> Result<BTreeMap<String, ThresholdDto>> {
    let rows: Vec<ThresholdRow> = sqlx::query_as(queries::MONITORING_SELECT_THRESHOLDS)
        .bind(company)
        .bind(device)
        .fetch_all(conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.metric_path,
                ThresholdDto {
                    warning_at: row.warning_at,
                    critical_at: row.critical_at,
                },
            )
        })
        .collect())
}

fn project_performance(value: Option<Value>) -> Result<Option<Value>> {
    value
        .map(|value| {
            let performance: Performance =
                serde_json::from_value(value).map_err(|_| Error::internal())?;
            serde_json::to_value(performance).map_err(|_| Error::internal())
        })
        .transpose()
}

fn project_snapshot(value: Option<Value>) -> Result<Option<Value>> {
    value
        .map(|value| {
            let snapshot: DeviceSnapshot =
                serde_json::from_value(value).map_err(|_| Error::internal())?;
            serde_json::to_value(snapshot).map_err(|_| Error::internal())
        })
        .transpose()
}

pub(crate) async fn monitoring(
    app: App,
    company: String,
    device: String,
    query: Option<String>,
    context: RequestContext,
) -> Result<Outcome> {
    let who = context.identity;
    let company = parse_company(&company)?;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, &[DevicesRead]).await?;
    let window = parse_window_minutes(query.as_deref())?;
    ensure_device(&mut tx, company, &device).await?;
    let to: DateTime<Utc> = sqlx::query_scalar(queries::MONITORING_SELECT_NOW)
        .fetch_one(&mut *tx)
        .await?;
    let from = to - Duration::minutes(window);

    let mut telemetry_rows: Vec<TelemetryRow> =
        sqlx::query_as(queries::MONITORING_SELECT_TELEMETRY)
            .bind(company)
            .bind(&device)
            .bind(from)
            .bind(to)
            .bind(TELEMETRY_LIMIT + 1)
            .fetch_all(&mut *tx)
            .await?;
    let telemetry_truncated = telemetry_rows.len() as i64 > TELEMETRY_LIMIT;
    telemetry_rows.truncate(TELEMETRY_LIMIT as usize);

    let mut event_rows: Vec<EventRow> = sqlx::query_as(queries::MONITORING_SELECT_EVENTS)
        .bind(company)
        .bind(&device)
        .bind(from)
        .bind(to)
        .bind(EVENT_LIMIT + 1)
        .fetch_all(&mut *tx)
        .await?;
    let events_truncated = event_rows.len() as i64 > EVENT_LIMIT;
    event_rows.truncate(EVENT_LIMIT as usize);

    let thresholds = load_thresholds(&mut tx, company, &device).await?;
    tx.commit().await?;

    let device_ref = device.as_str();
    let mut telemetry = Vec::with_capacity(telemetry_rows.len());
    for row in telemetry_rows {
        let health: Health = serde_json::from_value(row.health).map_err(|_| Error::internal())?;
        telemetry.push(json!({
            "device": {"id": device_ref},
            "captured_at": row.captured_at,
            "health": health,
            "performance": project_performance(row.performance)?,
        }));
    }
    let mut events = Vec::with_capacity(event_rows.len());
    for row in event_rows {
        events.push(json!({
            "device": {"id": device_ref},
            "event": {
                "id": row.id,
                "code": row.code,
                "occurred_at": row.occurred_at,
            },
            "device_snapshot": project_snapshot(row.device_snapshot)?,
            "performance": project_performance(row.performance)?,
        }));
    }
    Ok(Outcome::Json(json!({
        "device_id": device_ref,
        "range": {"from": from, "to": to},
        "truncated": {
            "telemetry": telemetry_truncated,
            "events": events_truncated,
        },
        "thresholds": thresholds,
        "telemetry": telemetry,
        "events": events,
    })))
}
