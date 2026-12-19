use crate::{
    application::{RequestContext, access::TenantPermission::ReportsRead},
    domain::{
        error::{Error, Result},
        statistics::{
            MAX_STATISTICS_SNAPSHOT_ROWS, StatisticsMetadata, StatisticsQuery, StatisticsSide,
            StatisticsSnapshot,
        },
    },
    infrastructure::statistics_repository as repo,
    state::App,
};
use chrono::{NaiveDate, Utc};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

fn union_companies(query: &StatisticsQuery) -> Result<Vec<Uuid>> {
    let mut companies = BTreeSet::new();
    for selection in [&query.primary, &query.comparison] {
        for company in &selection.companies {
            let id = Uuid::parse_str(company).map_err(|_| Error::internal())?;
            companies.insert(id);
        }
    }
    Ok(companies.into_iter().collect())
}

pub(crate) async fn create_snapshot(
    app: App,
    context: RequestContext,
    body: Result<StatisticsQuery>,
) -> Result<serde_json::Value> {
    let query = crate::application::statistics::catalog::normalize_query(&body?)?;
    let now = Utc::now();
    let who = context.identity;
    let union = union_companies(&query)?;
    let mut tx = app.pool.begin().await?;
    repo::set_repeatable_read(&mut tx).await?;
    let mut flags = HashMap::new();
    if union.is_empty() {
        super::ensure_account(&mut tx, &who).await?;
    } else {
        for company in &union {
            let company_flags =
                super::authorize_company(&mut tx, &who, *company, &[ReportsRead]).await?;
            flags.insert(*company, company_flags);
        }
        repo::check_source_available(&mut tx, &union).await?;
    }
    let company_rows = repo::companies_by_ids(&mut tx, &union).await?;
    if company_rows.len() != union.len() {
        return Err(Error::internal());
    }
    let catalog_data = crate::application::statistics::catalog::load_catalog_data(
        &mut tx,
        &company_rows,
        &flags,
        now,
    )
    .await?;
    crate::application::statistics::catalog::validate_options(&query, &catalog_data)?;
    let weights = repo::event_weights(&mut tx, &union).await?;
    let primary = crate::application::statistics::engine::materialize_side(
        &mut tx,
        &query.primary,
        &catalog_data,
        &weights,
    )
    .await?;
    let comparison = crate::application::statistics::engine::materialize_side(
        &mut tx,
        &query.comparison,
        &catalog_data,
        &weights,
    )
    .await?;
    if (primary.events.len() + comparison.events.len()) as i64 > MAX_STATISTICS_SNAPSHOT_ROWS {
        return Err(Error::new(422, "SNAPSHOT_TOO_LARGE")
            .details(serde_json::json!({"max_items": MAX_STATISTICS_SNAPSHOT_ROWS})));
    }
    let crate::application::statistics::engine::MaterializedSide {
        totals: mut primary_totals,
        rows: primary_rows,
        events: primary_events,
        complete_dates: primary_complete,
    } = primary;
    let crate::application::statistics::engine::MaterializedSide {
        totals: mut comparison_totals,
        rows: comparison_rows,
        events: comparison_events,
        complete_dates: comparison_complete,
    } = comparison;

    let same_scope = query.primary.same_scope(&query.comparison);
    let primary_dates = query.primary.period.dates();
    let comparison_dates = query.comparison.period.dates();
    let selected_companies: Vec<&crate::application::statistics::catalog::CompanyInfo> =
        catalog_data
            .companies
            .iter()
            .filter(|company| query.primary.companies.contains(&company.id.to_string()))
            .collect();
    let completed = |date: NaiveDate| -> bool {
        !selected_companies.is_empty()
            && selected_companies
                .iter()
                .all(|company| date < now.with_timezone(&company.timezone).date_naive())
    };
    let mut comparable_days = 0i64;
    let mut primary_paired: BTreeSet<NaiveDate> = BTreeSet::new();
    let mut comparison_paired: BTreeSet<NaiveDate> = BTreeSet::new();
    if same_scope {
        for (primary_date, comparison_date) in primary_dates.iter().zip(comparison_dates.iter()) {
            if completed(*primary_date)
                && completed(*comparison_date)
                && primary_complete.contains(primary_date)
                && comparison_complete.contains(comparison_date)
            {
                comparable_days += 1;
                primary_paired.insert(*primary_date);
                comparison_paired.insert(*comparison_date);
            }
        }
    }
    if comparable_days > 0 {
        primary_totals.comparable_total = Some(
            primary_events
                .iter()
                .filter(|event| primary_paired.contains(&event.local_date))
                .count() as i64,
        );
        comparison_totals.comparable_total = Some(
            comparison_events
                .iter()
                .filter(|event| comparison_paired.contains(&event.local_date))
                .count() as i64,
        );
    }

    let snapshot_id = format!("st_{}", Uuid::new_v4().simple());
    let snapshot = StatisticsSnapshot {
        id: snapshot_id.clone(),
        primary: primary_totals,
        comparison: comparison_totals,
        comparable_days,
    };
    let metadata = StatisticsMetadata {
        query: query.clone(),
        catalog: catalog_data.to_dto(),
    };
    let query_value = serde_json::to_value(&query).map_err(|_| Error::internal())?;
    let response_value = serde_json::to_value(&snapshot).map_err(|_| Error::internal())?;
    let metadata_value = serde_json::to_value(&metadata).map_err(|_| Error::internal())?;
    repo::insert_snapshot(
        &mut tx,
        repo::SnapshotInsert {
            snapshot_id: &snapshot_id,
            user_id: who.sub,
            query: &query_value,
            response: &response_value,
            metadata: &metadata_value,
        },
    )
    .await?;
    for row in primary_rows {
        repo::insert_snapshot_row(&mut tx, &snapshot_id, StatisticsSide::Primary, row).await?;
    }
    for row in comparison_rows {
        repo::insert_snapshot_row(&mut tx, &snapshot_id, StatisticsSide::Comparison, row).await?;
    }
    repo::insert_snapshot_event(
        &mut tx,
        &snapshot_id,
        StatisticsSide::Primary,
        &primary_events,
    )
    .await?;
    repo::insert_snapshot_event(
        &mut tx,
        &snapshot_id,
        StatisticsSide::Comparison,
        &comparison_events,
    )
    .await?;
    tx.commit().await?;
    Ok(response_value)
}
