use crate::domain::statistics::StatisticsSide;
use crate::infrastructure::queries::statistics as queries;
use crate::infrastructure::support::{Error, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

const SNAPSHOT_EVENT_BATCH_SIZE: usize = 500;

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct CompanyRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) business_timezone: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct EventTypeRow {
    pub(crate) company_id: Uuid,
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct LocationRow {
    pub(crate) company_id: Uuid,
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct DeviceRow {
    pub(crate) company_id: Uuid,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) location_id: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct HistoricalTypeRow {
    pub(crate) company_id: Uuid,
    pub(crate) event_type_id: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct HistoricalLocationRow {
    pub(crate) company_id: Uuid,
    pub(crate) location_id: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct HistoricalDeviceRow {
    pub(crate) company_id: Uuid,
    pub(crate) device_id: String,
    pub(crate) location_id: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct TypeMappingRow {
    pub(crate) company_id: Uuid,
    pub(crate) event_type_id: String,
    pub(crate) canonical_id: String,
    pub(crate) label: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct ObservationDayRow {
    pub(crate) company_id: Uuid,
    pub(crate) local_date: NaiveDate,
    pub(crate) location_id: String,
    pub(crate) device_id: String,
    pub(crate) coverage: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct ObservationVolumeRow {
    pub(crate) company_id: Uuid,
    pub(crate) local_date: NaiveDate,
    pub(crate) location_id: String,
    pub(crate) device_id: String,
    pub(crate) direction: String,
    pub(crate) volume: f64,
    pub(crate) unit: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct ObservationHourRow {
    pub(crate) company_id: Uuid,
    pub(crate) local_date: NaiveDate,
    pub(crate) hour: i16,
    pub(crate) occurrence: i16,
    pub(crate) location_id: String,
    pub(crate) device_id: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct EventWeightRow {
    pub(crate) company_id: Uuid,
    pub(crate) event_type_id: String,
    pub(crate) category_code: String,
    pub(crate) direction: String,
    pub(crate) coefficient: Option<f64>,
    pub(crate) valid_from: DateTime<Utc>,
    pub(crate) valid_to: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct EventRow {
    pub(crate) id: String,
    pub(crate) event_type_id: String,
    pub(crate) category_code: String,
    pub(crate) location_id: String,
    pub(crate) device_id: String,
    pub(crate) occurred_at: DateTime<Utc>,
    pub(crate) status: String,
    pub(crate) is_erroneous: bool,
}

#[derive(Serialize)]
pub(crate) struct SnapshotEventInsert {
    pub(crate) company_id: Uuid,
    pub(crate) event_id: String,
    pub(crate) occurred_at: DateTime<Utc>,
    pub(crate) local_date: NaiveDate,
    pub(crate) local_hour: i16,
    pub(crate) local_occurrence: i16,
    pub(crate) event_type_id: String,
    pub(crate) event_type_name: String,
    pub(crate) category_code: String,
    pub(crate) location_id: String,
    pub(crate) location_name: String,
    pub(crate) device_id: String,
    pub(crate) device_name: String,
    pub(crate) type_option_id: String,
    pub(crate) place_option_id: String,
    pub(crate) status: String,
    pub(crate) is_erroneous: bool,
}

pub(crate) struct SnapshotRowInsert {
    pub(crate) row_id: String,
    pub(crate) group_kind: &'static str,
    pub(crate) type_ref: Option<String>,
    pub(crate) place_ref: Option<String>,
    pub(crate) title: String,
    pub(crate) note: String,
    pub(crate) count: i64,
    pub(crate) codes: Vec<String>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct SnapshotHeader {
    pub(crate) user_id: Uuid,
    pub(crate) query_json: Value,
    pub(crate) response_json: Value,
    pub(crate) metadata_json: Value,
    pub(crate) expired: bool,
}

#[derive(sqlx::FromRow)]
pub(crate) struct SnapshotRowRecord {
    pub(crate) type_ref: Option<String>,
    pub(crate) place_ref: Option<String>,
    pub(crate) count: i32,
}

#[derive(sqlx::FromRow)]
pub(crate) struct DetailsDayRow {
    pub(crate) local_date: String,
    pub(crate) count: i32,
}

#[derive(sqlx::FromRow)]
pub(crate) struct DetailsCameraRow {
    pub(crate) company_id: String,
    pub(crate) device_id: String,
    pub(crate) device_name: String,
    pub(crate) count: i32,
}

#[derive(sqlx::FromRow)]
pub(crate) struct DetailsEventRow {
    pub(crate) company_id: String,
    pub(crate) event_id: String,
    pub(crate) occurred_at: DateTime<Utc>,
    pub(crate) device_name: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct ExportEventRow {
    pub(crate) side: String,
    pub(crate) company_id: String,
    pub(crate) event_id: String,
    pub(crate) occurred_at: DateTime<Utc>,
    pub(crate) local_date: String,
    pub(crate) local_hour: i16,
    pub(crate) local_occurrence: i16,
    pub(crate) event_type_id: String,
    pub(crate) event_type_name: String,
    pub(crate) category_code: String,
    pub(crate) location_id: String,
    pub(crate) location_name: String,
    pub(crate) device_id: String,
    pub(crate) device_name: String,
    pub(crate) type_option_id: String,
    pub(crate) place_option_id: String,
    pub(crate) status: String,
    pub(crate) is_erroneous: bool,
}

pub(crate) async fn set_repeatable_read(conn: &mut PgConnection) -> Result<()> {
    sqlx::query(queries::SET_TRANSACTION_REPEATABLE_READ)
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn all_companies(conn: &mut PgConnection) -> Result<Vec<CompanyRow>> {
    Ok(sqlx::query_as(queries::SELECT_ALL_COMPANIES)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn companies_by_ids(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<CompanyRow>> {
    Ok(sqlx::query_as(queries::SELECT_COMPANIES_BY_IDS)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn event_types(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<EventTypeRow>> {
    Ok(sqlx::query_as(queries::SELECT_EVENT_TYPES)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn locations(conn: &mut PgConnection, ids: &[Uuid]) -> Result<Vec<LocationRow>> {
    Ok(sqlx::query_as(queries::SELECT_LOCATIONS)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn devices(conn: &mut PgConnection, ids: &[Uuid]) -> Result<Vec<DeviceRow>> {
    Ok(sqlx::query_as(queries::SELECT_DEVICES)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn historical_event_types(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<HistoricalTypeRow>> {
    Ok(sqlx::query_as(queries::SELECT_HISTORICAL_EVENT_TYPES)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn historical_locations(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<HistoricalLocationRow>> {
    Ok(sqlx::query_as(queries::SELECT_HISTORICAL_LOCATIONS)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn historical_devices(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<HistoricalDeviceRow>> {
    Ok(sqlx::query_as(queries::SELECT_HISTORICAL_DEVICES)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn type_mappings(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<TypeMappingRow>> {
    Ok(sqlx::query_as(queries::SELECT_TYPE_MAPPINGS)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn source_status(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, bool)>> {
    Ok(sqlx::query_as(queries::SELECT_SOURCE_STATUS)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn observation_days(
    conn: &mut PgConnection,
    ids: &[Uuid],
    from: NaiveDate,
    through: NaiveDate,
) -> Result<Vec<ObservationDayRow>> {
    Ok(sqlx::query_as(queries::SELECT_OBSERVATION_DAYS)
        .bind(ids.to_vec())
        .bind(from)
        .bind(through)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn observation_volumes(
    conn: &mut PgConnection,
    ids: &[Uuid],
    from: NaiveDate,
    through: NaiveDate,
) -> Result<Vec<ObservationVolumeRow>> {
    Ok(sqlx::query_as(queries::SELECT_OBSERVATION_VOLUMES)
        .bind(ids.to_vec())
        .bind(from)
        .bind(through)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn observation_hours(
    conn: &mut PgConnection,
    ids: &[Uuid],
    from: NaiveDate,
    through: NaiveDate,
) -> Result<Vec<ObservationHourRow>> {
    Ok(sqlx::query_as(queries::SELECT_OBSERVATION_HOURS)
        .bind(ids.to_vec())
        .bind(from)
        .bind(through)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn event_weights(
    conn: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<EventWeightRow>> {
    Ok(sqlx::query_as(queries::SELECT_EVENT_WEIGHTS)
        .bind(ids.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) struct SelectionEventQuery<'a> {
    pub(crate) company: Uuid,
    pub(crate) start: DateTime<Utc>,
    pub(crate) end: DateTime<Utc>,
    pub(crate) places: &'a [String],
    pub(crate) cameras: &'a [String],
    pub(crate) types: &'a [String],
}

pub(crate) async fn selection_events(
    conn: &mut PgConnection,
    query: SelectionEventQuery<'_>,
) -> Result<Vec<EventRow>> {
    Ok(sqlx::query_as(queries::SELECT_SELECTION_EVENTS)
        .bind(query.company)
        .bind(query.start)
        .bind(query.end)
        .bind(query.places.to_vec())
        .bind(query.cameras.to_vec())
        .bind(query.types.to_vec())
        .fetch_all(conn)
        .await?)
}

pub(crate) struct SnapshotInsert<'a> {
    pub(crate) snapshot_id: &'a str,
    pub(crate) user_id: Uuid,
    pub(crate) query: &'a Value,
    pub(crate) response: &'a Value,
    pub(crate) metadata: &'a Value,
}

pub(crate) async fn insert_snapshot(
    conn: &mut PgConnection,
    snapshot: SnapshotInsert<'_>,
) -> Result<()> {
    sqlx::query(queries::INSERT_SNAPSHOT)
        .bind(snapshot.snapshot_id)
        .bind(snapshot.user_id)
        .bind(snapshot.query)
        .bind(snapshot.response)
        .bind(snapshot.metadata)
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn insert_snapshot_row(
    conn: &mut PgConnection,
    snapshot_id: &str,
    side: StatisticsSide,
    row: SnapshotRowInsert,
) -> Result<()> {
    sqlx::query(queries::INSERT_SNAPSHOT_ROW)
        .bind(snapshot_id)
        .bind(side.wire())
        .bind(row.row_id)
        .bind(row.group_kind)
        .bind(row.type_ref)
        .bind(row.place_ref)
        .bind(row.title)
        .bind(row.note)
        .bind(row.count)
        .bind(serde_json::to_value(row.codes).map_err(|_| Error::internal())?)
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn insert_snapshot_event(
    conn: &mut PgConnection,
    snapshot_id: &str,
    side: StatisticsSide,
    events: &[SnapshotEventInsert],
) -> Result<()> {
    for batch in events.chunks(SNAPSHOT_EVENT_BATCH_SIZE) {
        let payload = serde_json::to_value(batch).map_err(|_| Error::internal())?;
        sqlx::query(queries::INSERT_SNAPSHOT_EVENT)
            .bind(snapshot_id)
            .bind(side.wire())
            .bind(payload)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

pub(crate) async fn snapshot_header(
    conn: &mut PgConnection,
    snapshot_id: &str,
) -> Result<Option<SnapshotHeader>> {
    Ok(sqlx::query_as(queries::SELECT_SNAPSHOT_HEADER)
        .bind(snapshot_id)
        .fetch_optional(conn)
        .await?)
}

pub(crate) async fn snapshot_row(
    conn: &mut PgConnection,
    snapshot_id: &str,
    side: StatisticsSide,
    row_id: &str,
) -> Result<Option<SnapshotRowRecord>> {
    Ok(sqlx::query_as(queries::SELECT_SNAPSHOT_ROW)
        .bind(snapshot_id)
        .bind(side.wire())
        .bind(row_id)
        .fetch_optional(conn)
        .await?)
}

pub(crate) async fn details_by_day(
    conn: &mut PgConnection,
    snapshot_id: &str,
    side: StatisticsSide,
    type_ref: Option<&str>,
    place_ref: Option<&str>,
) -> Result<Vec<DetailsDayRow>> {
    Ok(sqlx::query_as(queries::SELECT_DETAILS_BY_DAY)
        .bind(snapshot_id)
        .bind(side.wire())
        .bind(type_ref)
        .bind(place_ref)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn details_by_camera(
    conn: &mut PgConnection,
    snapshot_id: &str,
    side: StatisticsSide,
    type_ref: Option<&str>,
    place_ref: Option<&str>,
) -> Result<Vec<DetailsCameraRow>> {
    Ok(sqlx::query_as(queries::SELECT_DETAILS_BY_CAMERA)
        .bind(snapshot_id)
        .bind(side.wire())
        .bind(type_ref)
        .bind(place_ref)
        .fetch_all(conn)
        .await?)
}

pub(crate) struct DetailsEventsQuery<'a> {
    pub(crate) snapshot_id: &'a str,
    pub(crate) side: StatisticsSide,
    pub(crate) type_ref: Option<&'a str>,
    pub(crate) place_ref: Option<&'a str>,
    pub(crate) offset: i64,
    pub(crate) limit: i64,
}

pub(crate) async fn details_events(
    conn: &mut PgConnection,
    query: DetailsEventsQuery<'_>,
) -> Result<Vec<DetailsEventRow>> {
    Ok(sqlx::query_as(queries::SELECT_DETAILS_EVENTS)
        .bind(query.snapshot_id)
        .bind(query.side.wire())
        .bind(query.type_ref)
        .bind(query.place_ref)
        .bind(query.offset)
        .bind(query.limit)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn export_events(
    conn: &mut PgConnection,
    snapshot_id: &str,
) -> Result<Vec<ExportEventRow>> {
    Ok(sqlx::query_as(queries::SELECT_EXPORT_EVENTS)
        .bind(snapshot_id)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn delete_expired_snapshots(pool: &PgPool) -> Result<u64> {
    Ok(sqlx::query(queries::DELETE_EXPIRED_SNAPSHOTS)
        .execute(pool)
        .await?
        .rows_affected())
}

pub(crate) async fn check_source_available(
    conn: &mut PgConnection,
    companies: &[Uuid],
) -> Result<()> {
    let rows = source_status(conn, companies).await?;
    if rows.iter().any(|(_, available)| !*available) {
        return Err(Error::new(503, "STATISTICS_SOURCE_UNAVAILABLE"));
    }
    Ok(())
}
