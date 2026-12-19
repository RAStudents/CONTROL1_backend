use crate::{
    application::RequestContext,
    domain::{
        error::{Error, Result},
        statistics::{
            STATISTICS_DETAILS_PAGE_SIZE, StatisticsDetails, StatisticsEvent, StatisticsQuery,
            StatisticsRow, StatisticsSide, filter_error, timestamp_label,
        },
    },
    infrastructure::support as api,
    state::App,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct DetailsCursor {
    format_version: u8,
    key_id: String,
    user_id: Uuid,
    snapshot_id: String,
    side: String,
    row_id: String,
    offset: i64,
    issued_at: i64,
}

struct ParsedRequest {
    comparison: bool,
    row: String,
    cursor: Option<String>,
}

fn parse_request(raw: Option<&str>) -> Result<ParsedRequest> {
    let mut comparison = None;
    let mut row = None;
    let mut cursor = None;
    let mut invalid = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let key = key.as_ref();
        let value = value.into_owned();
        if !seen.insert(key.to_owned()) {
            invalid.push(key.to_owned());
            continue;
        }
        match key {
            "comparison" => match value.as_str() {
                "true" => comparison = Some(true),
                "false" => comparison = Some(false),
                _ => invalid.push("comparison".into()),
            },
            "row" => {
                if value.is_empty() || value.len() > 512 || value.contains('\0') {
                    invalid.push("row".into());
                } else {
                    row = Some(value);
                }
            }
            "cursor" => {
                if value.is_empty() || value.len() > 4096 || value.contains('\0') {
                    invalid.push("cursor".into());
                } else {
                    cursor = Some(value);
                }
            }
            other => invalid.push(other.to_owned()),
        }
    }
    if comparison.is_none() && !invalid.iter().any(|field| field == "comparison") {
        invalid.push("comparison".into());
    }
    if row.is_none() && !invalid.iter().any(|field| field == "row") {
        invalid.push("row".into());
    }
    if !invalid.is_empty() {
        invalid.sort();
        invalid.dedup();
        let fields: Vec<&str> = invalid.iter().map(String::as_str).collect();
        return Err(filter_error(&fields));
    }
    Ok(ParsedRequest {
        comparison: comparison.unwrap_or(false),
        row: row.unwrap_or_default(),
        cursor,
    })
}

#[derive(Clone, Copy)]
struct CursorRequest<'a> {
    app: &'a App,
    raw: &'a str,
    user_id: Uuid,
    snapshot_id: &'a str,
    side: StatisticsSide,
    row_id: &'a str,
    count: i64,
}

fn parse_cursor(request: CursorRequest<'_>) -> Result<i64> {
    let invalid = || Error::new(400, "CURSOR_INVALID");
    let cursor: DetailsCursor =
        api::verify(&request.app.cursor_key, request.raw).ok_or_else(invalid)?;
    let now = Utc::now().timestamp();
    if cursor.format_version != 1
        || cursor.key_id != request.app.cursor_key_id
        || cursor.user_id != request.user_id
        || cursor.snapshot_id != request.snapshot_id
        || cursor.side != request.side.wire()
        || cursor.row_id != request.row_id
        || cursor.offset < 0
        || cursor.offset > request.count
        || cursor.issued_at > now + 60
    {
        return Err(invalid());
    }
    Ok(cursor.offset)
}

fn union_companies(query: &StatisticsQuery) -> Result<Vec<Uuid>> {
    let mut companies = std::collections::BTreeSet::new();
    for selection in [&query.primary, &query.comparison] {
        for company in &selection.companies {
            let id = Uuid::parse_str(company).map_err(|_| Error::internal())?;
            companies.insert(id);
        }
    }
    Ok(companies.into_iter().collect())
}

pub(crate) async fn details(
    app: App,
    snapshot_id: String,
    context: RequestContext,
    raw_query: Option<String>,
) -> Result<Value> {
    let request = parse_request(raw_query.as_deref())?;
    if snapshot_id.is_empty() || snapshot_id.len() > 128 || snapshot_id.contains('\0') {
        return Err(Error::missing());
    }
    let who = context.identity.sub;
    let mut tx = app.pool.begin().await?;
    let header =
        crate::infrastructure::statistics_repository::snapshot_header(&mut tx, &snapshot_id)
            .await?
            .filter(|header| header.user_id == who)
            .ok_or_else(Error::missing)?;
    let query: StatisticsQuery =
        serde_json::from_value(header.query_json).map_err(|_| Error::internal())?;
    let companies = union_companies(&query)?;
    super::authorize_companies(
        &mut tx,
        &context.identity,
        &companies,
        &[crate::application::access::TenantPermission::ReportsRead],
    )
    .await?;
    if header.expired {
        return Err(Error::new(410, "SNAPSHOT_EXPIRED"));
    }
    let side = if request.comparison {
        StatisticsSide::Comparison
    } else {
        StatisticsSide::Primary
    };
    let row = crate::infrastructure::statistics_repository::snapshot_row(
        &mut tx,
        &snapshot_id,
        side,
        &request.row,
    )
    .await?
    .ok_or_else(Error::missing)?;
    let count = i64::from(row.count);
    let offset = match request.cursor.as_deref() {
        Some(raw) => parse_cursor(CursorRequest {
            app: &app,
            raw,
            user_id: who,
            snapshot_id: &snapshot_id,
            side,
            row_id: &request.row,
            count,
        })?,
        None => 0,
    };
    let by_day_rows = crate::infrastructure::statistics_repository::details_by_day(
        &mut tx,
        &snapshot_id,
        side,
        row.type_ref.as_deref(),
        row.place_ref.as_deref(),
    )
    .await?;
    let by_camera_rows = crate::infrastructure::statistics_repository::details_by_camera(
        &mut tx,
        &snapshot_id,
        side,
        row.type_ref.as_deref(),
        row.place_ref.as_deref(),
    )
    .await?;
    let mut event_rows = crate::infrastructure::statistics_repository::details_events(
        &mut tx,
        crate::infrastructure::statistics_repository::DetailsEventsQuery {
            snapshot_id: &snapshot_id,
            side,
            type_ref: row.type_ref.as_deref(),
            place_ref: row.place_ref.as_deref(),
            offset,
            limit: STATISTICS_DETAILS_PAGE_SIZE + 1,
        },
    )
    .await?;
    let has_more = event_rows.len() as i64 > STATISTICS_DETAILS_PAGE_SIZE;
    if has_more {
        event_rows.truncate(STATISTICS_DETAILS_PAGE_SIZE as usize);
    }
    let next_cursor = if has_more {
        Some(api::sign(
            &app.cursor_key,
            &DetailsCursor {
                format_version: 1,
                key_id: app.cursor_key_id.clone(),
                user_id: who,
                snapshot_id: snapshot_id.clone(),
                side: side.wire().to_owned(),
                row_id: request.row.clone(),
                offset: offset + event_rows.len() as i64,
                issued_at: Utc::now().timestamp(),
            },
        )?)
    } else {
        None
    };
    let details = StatisticsDetails {
        by_day: by_day_rows
            .into_iter()
            .map(|row| StatisticsRow {
                id: format!("day:{}", row.local_date),
                title: row.local_date,
                note: String::new(),
                count: i64::from(row.count),
                codes: Vec::new(),
            })
            .collect(),
        by_camera: by_camera_rows
            .into_iter()
            .map(|row| StatisticsRow {
                id: format!("camera:{}:{}", row.company_id, row.device_id),
                title: row.device_name,
                note: String::new(),
                count: i64::from(row.count),
                codes: Vec::new(),
            })
            .collect(),
        events: event_rows
            .into_iter()
            .map(|row| StatisticsEvent {
                company_id: row.company_id,
                id: row.event_id,
                occurred: timestamp_label(row.occurred_at),
                camera: row.device_name,
            })
            .collect(),
        next_cursor,
    };
    tx.commit().await?;
    serde_json::to_value(details).map_err(|_| Error::internal())
}
