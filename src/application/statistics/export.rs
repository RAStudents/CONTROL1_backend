use crate::{
    application::{
        RequestContext,
        access::TenantPermission::{EventsRead, ReportsExport, ReportsRead},
    },
    domain::{
        error::{Error, Result},
        limits::MAX_EXPORT_ROWS,
        statistics::{StatisticsMetadata, StatisticsQuery, StatisticsSnapshot},
    },
    infrastructure::statistics_export::{StatisticsExportData, build_workbook},
    state::App,
};
use uuid::Uuid;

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

pub(crate) async fn export(
    app: App,
    snapshot_id: String,
    context: RequestContext,
) -> Result<Vec<u8>> {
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
        &[ReportsRead, ReportsExport, EventsRead],
    )
    .await?;
    if header.expired {
        return Err(Error::new(410, "SNAPSHOT_EXPIRED"));
    }
    let snapshot: StatisticsSnapshot =
        serde_json::from_value(header.response_json).map_err(|_| Error::internal())?;
    let metadata: StatisticsMetadata =
        serde_json::from_value(header.metadata_json).map_err(|_| Error::internal())?;
    let events =
        crate::infrastructure::statistics_repository::export_events(&mut tx, &snapshot_id).await?;
    if events.len() as i64 > MAX_EXPORT_ROWS {
        return Err(Error::new(422, "EXPORT_LIMIT_EXCEEDED"));
    }
    tx.commit().await?;
    let data = StatisticsExportData {
        snapshot,
        metadata,
        events,
    };
    tokio::task::spawn_blocking(move || build_workbook(&data))
        .await
        .map_err(|_| Error::internal())?
}
