use super::media::MediaKind;
use super::{company, response, valid_media};
use crate::application::access::AccessLock;
use crate::application::{
    ReplayStatus,
    access::{self as auth, TenantPermission::DevicesCreate},
};
use crate::domain::events::INGEST;
use crate::domain::monitoring::{
    PerformanceInput, SnapshotInput, parse_performance_option, parse_snapshot, validation_error,
};
use crate::infrastructure::event_repository::{
    allocate, current, lock_key, outbox, save, saved, summary_value,
};
use crate::{
    application::{Outcome, RequestContext},
    domain::error::{Error, Result},
    infrastructure::support as api,
    state::App,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::infrastructure::queries::events_ingestion as queries;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NewEvent {
    id: String,
    event_type_id: String,
    category_code: String,
    location_id: String,
    device_id: String,
    occurred_at: DateTime<Utc>,
    preview_url: String,
    video_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_snapshot: Option<SnapshotInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    performance: Option<PerformanceInput>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ingest {
    events: Vec<NewEvent>,
}

struct PreparedEvent {
    id: String,
    event_type_id: String,
    category_code: String,
    location_id: String,
    device_id: String,
    occurred_at: DateTime<Utc>,
    preview_url: String,
    video_url: Option<String>,
    event_code: String,
    device_snapshot: Option<Value>,
    performance: Option<Value>,
}

fn validate_code(code: &str, field: &str) -> Result<()> {
    if code.is_empty() || code.contains('\0') || code.chars().count() > 128 {
        Err(validation_error([field.to_owned()]))
    } else {
        Ok(())
    }
}

fn prepare_event(event: NewEvent) -> Result<PreparedEvent> {
    let event_code = match (event.code, event.event_code) {
        (Some(_), Some(_)) => {
            return Err(validation_error([
                "code".to_owned(),
                "event_code".to_owned(),
            ]));
        }
        (Some(code), None) => {
            validate_code(&code, "code")?;
            code
        }
        (None, Some(code)) => {
            validate_code(&code, "event_code")?;
            code
        }
        (None, None) => event.event_type_id.clone(),
    };
    let device_snapshot = event
        .device_snapshot
        .map(parse_snapshot)
        .transpose()?
        .map(serde_json::to_value)
        .transpose()
        .map_err(|_| Error::internal())?;
    let performance = parse_performance_option(event.performance)?
        .map(serde_json::to_value)
        .transpose()
        .map_err(|_| Error::internal())?;
    Ok(PreparedEvent {
        id: event.id,
        event_type_id: event.event_type_id,
        category_code: event.category_code,
        location_id: event.location_id,
        device_id: event.device_id,
        occurred_at: event.occurred_at,
        preview_url: event.preview_url,
        video_url: event.video_url,
        event_code,
        device_snapshot,
        performance,
    })
}

pub(crate) async fn ingest(
    app: App,
    id: String,
    context: RequestContext,
    data: Result<Ingest>,
) -> Result<Outcome> {
    let company = company(&id)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    auth::access(&mut tx, &who, company, AccessLock::Shared)
        .await?
        .require(&[DevicesCreate])?;
    let batch = data?;
    let size = batch.events.len() as i64;
    if !(1..=app.max_batch).contains(&size)
        || batch.events.iter().any(|e| {
            !(1..=64).contains(&e.id.chars().count())
                || e.id.contains('\0')
                || !valid_media(&app, &e.preview_url, MediaKind::Preview)
                || e.video_url
                    .as_ref()
                    .is_some_and(|url| !valid_media(&app, url, MediaKind::Video))
                || [
                    &e.event_type_id,
                    &e.category_code,
                    &e.location_id,
                    &e.device_id,
                ]
                .iter()
                .any(|s| s.is_empty() || s.contains('\0'))
        })
    {
        return Err(Error::invalid());
    }
    let key = context.key()?;
    let hash = api::sha(
        [
            format!("POST:/api/v1/companies/{company}/events/ingest:").into_bytes(),
            api::canonical(&batch)?,
        ]
        .concat(),
    );
    let prepared = batch
        .events
        .into_iter()
        .map(prepare_event)
        .collect::<Result<Vec<_>>>()?;
    lock_key(&mut tx, who.sub, company, INGEST, &key).await?;
    if let Some((code, dto)) = saved(&mut tx, (who.sub, company, INGEST, &key), &hash).await? {
        tx.commit().await?;
        return Ok(response(code, dto, ReplayStatus::Replayed));
    }
    let last = allocate(&mut tx, company, size, app.max_batch).await?;
    let first = last
        .checked_sub(size - 1)
        .filter(|&s| s > 0)
        .ok_or_else(Error::internal)?;
    for (seq, e) in (first..=last).zip(prepared) {
        sqlx::query(queries::INGEST_INSERT_EVENTS)
            .bind(company)
            .bind(&e.id)
            .bind(seq)
            .bind(e.event_type_id)
            .bind(e.category_code)
            .bind(e.location_id)
            .bind(e.device_id)
            .bind(e.occurred_at)
            .bind(e.preview_url)
            .bind(e.video_url)
            .bind(e.event_code)
            .bind(e.device_snapshot)
            .bind(e.performance)
            .execute(&mut *tx)
            .await?;
        sqlx::query(queries::INGEST_INSERT_EVENT_VERSIONS)
            .bind(company)
            .bind(&e.id)
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        let dto = current(&mut tx, company, &e.id).await?;
        let summary = summary_value(&mut tx, company, seq).await?;
        let previous = summary_value(&mut tx, company, seq - 1).await?;
        let summary =
            (summary["today_events_count"] != previous["today_events_count"]).then_some(summary);
        outbox(
            &mut tx,
            company,
            seq,
            crate::infrastructure::event_repository::CommitChanges {
                created: Some(&dto),
                summary,
                ..Default::default()
            },
        )
        .await?;
    }
    let dto = json!({"first_sequence":first,"last_sequence":last,"count":size});
    save(&mut tx, (who.sub, company, INGEST, &key), &hash, 201, &dto).await?;
    tx.commit().await?;
    Ok(response(201, dto, ReplayStatus::Original))
}
