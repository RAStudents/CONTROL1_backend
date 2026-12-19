mod catalog;
mod details;
mod engine;
mod export;
mod snapshots;

pub(crate) use details::details;
pub(crate) use export::export;
pub(crate) use snapshots::create_snapshot;

use crate::{
    application::{
        RequestContext,
        access::{
            AccessLock, Identity, TenantPermission,
            TenantPermission::{EventsRead, ReportsExport, ReportsRead},
        },
    },
    domain::{
        error::{Error, Result, Status},
        statistics::StatisticsQuery,
    },
    infrastructure::statistics_repository as repo,
    state::App,
};
use serde_json::Value;
use sqlx::PgConnection;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use uuid::Uuid;

static CLEANUP_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CompanyFlags {
    pub(super) can_open_events: bool,
    pub(super) can_export: bool,
}

pub(super) async fn ensure_account(conn: &mut PgConnection, who: &Identity) -> Result<()> {
    crate::application::access::account(conn, who, AccessLock::Shared)
        .await
        .map(|_| ())
}

pub(super) async fn authorize_company(
    conn: &mut PgConnection,
    who: &Identity,
    company: Uuid,
    permissions: &[TenantPermission],
) -> Result<CompanyFlags> {
    let access = crate::application::access::access(conn, who, company, AccessLock::Shared).await?;
    access.require(permissions)?;
    Ok(CompanyFlags {
        can_open_events: access.require(&[EventsRead]).is_ok(),
        can_export: access
            .require(&[ReportsRead, ReportsExport, EventsRead])
            .is_ok(),
    })
}

pub(super) async fn authorize_companies(
    conn: &mut PgConnection,
    who: &Identity,
    companies: &[Uuid],
    permissions: &[TenantPermission],
) -> Result<()> {
    ensure_account(conn, who).await?;
    for company in companies {
        authorize_company(conn, who, *company, permissions).await?;
    }
    Ok(())
}

pub(crate) fn spawn_cleanup(app: App) {
    if CLEANUP_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if tokio::runtime::Handle::try_current().is_err() {
        CLEANUP_STARTED.store(false, Ordering::SeqCst);
        return;
    }
    tokio::spawn(async move {
        loop {
            match repo::delete_expired_snapshots(&app.pool).await {
                Ok(removed) => {
                    if removed > 0 {
                        tracing::debug!(removed, "expired statistics snapshots removed");
                    }
                }
                Err(error) => {
                    tracing::warn!(code = error.code, "statistics snapshot cleanup failed");
                }
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
}

pub(crate) async fn fetch_catalog(app: App, context: RequestContext) -> Result<Value> {
    spawn_cleanup(app.clone());
    let who = context.identity;
    let now = chrono::Utc::now();
    let mut tx = app.pool.begin().await?;
    repo::set_repeatable_read(&mut tx).await?;
    let rows = repo::all_companies(&mut tx).await?;
    ensure_account(&mut tx, &who).await?;
    let mut allowed_rows = Vec::new();
    let mut flags: HashMap<Uuid, CompanyFlags> = HashMap::new();
    for row in rows {
        let access =
            match crate::application::access::access(&mut tx, &who, row.id, AccessLock::Shared)
                .await
            {
                Ok(access) => access,
                Err(error) if error.status == Status(403) => continue,
                Err(error) => return Err(error),
            };
        if access.require(&[ReportsRead]).is_err() {
            continue;
        }
        flags.insert(
            row.id,
            CompanyFlags {
                can_open_events: access.require(&[EventsRead]).is_ok(),
                can_export: access
                    .require(&[ReportsRead, ReportsExport, EventsRead])
                    .is_ok(),
            },
        );
        allowed_rows.push(row);
    }
    let catalog_data = catalog::load_catalog_data(&mut tx, &allowed_rows, &flags, now).await?;
    let value = serde_json::to_value(catalog_data.to_dto()).map_err(|_| Error::internal())?;
    tx.commit().await?;
    Ok(value)
}

pub(crate) async fn snapshot(
    app: App,
    context: RequestContext,
    body: Result<StatisticsQuery>,
) -> Result<Value> {
    spawn_cleanup(app.clone());
    create_snapshot(app, context, body).await
}

pub(crate) async fn snapshot_details(
    app: App,
    snapshot_id: String,
    context: RequestContext,
    query: Option<String>,
) -> Result<Value> {
    spawn_cleanup(app.clone());
    details(app, snapshot_id, context, query).await
}

pub(crate) async fn snapshot_export(
    app: App,
    snapshot_id: String,
    context: RequestContext,
) -> Result<Vec<u8>> {
    spawn_cleanup(app.clone());
    export(app, snapshot_id, context).await
}
