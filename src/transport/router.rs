use crate::{
    infrastructure::support as api,
    state::App,
    transport::{
        audit, devices, http, management as mgmt, monitoring, statistics as stats, websocket as ws,
    },
};
use axum::{
    Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
};
use tower_http::cors::CorsLayer;
async fn response_headers(req: Request<Body>, next: Next) -> Response {
    let mut response = next.run(req).await;
    let status = response.status();
    let json_error = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|content| content.as_bytes().starts_with(b"application/json"));
    if (status.is_client_error() || status.is_server_error()) && !json_error {
        let code = if status.is_server_error() {
            "INTERNAL_ERROR"
        } else {
            "REQUEST_INVALID"
        };
        response = api::Error::new(status.as_u16(), code).into_response();
    }
    let headers = response.headers_mut();
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("private, no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}
pub(crate) fn router(app: App, cors: CorsLayer) -> Router {
    crate::application::statistics::spawn_cleanup(app.clone());
    let company = Router::new()
        .route("/access", get(http::access_company_access))
        .route(
            "/users",
            get(mgmt::company_users_list).post(mgmt::company_member_create),
        )
        .route(
            "/users/{user}",
            patch(mgmt::company_member_update).delete(mgmt::company_member_delete),
        )
        .route(
            "/users/{user}/transfer-email",
            post(mgmt::company_member_transfer),
        )
        .route("/users/{user}/suspend", post(mgmt::company_member_suspend))
        .route("/users/{user}/resume", post(mgmt::company_member_resume))
        .route("/users/{user}/history", get(mgmt::company_member_history))
        .route("/audit/events", get(audit::events))
        .route("/audit/events/{event}", get(audit::details))
        .route("/audit/filter-options", get(audit::filter_options))
        .route("/events", get(http::events_list))
        .route("/events/bootstrap", get(http::events_bootstrap))
        .route("/events/summary", get(http::events_summary))
        .route("/events/filter-options", get(http::events_options))
        .route("/events/ingest", post(http::events_ingest))
        .route("/events/{event}/acknowledge", put(http::events_acknowledge))
        .route("/events/{event}/erroneous", post(http::events_erroneous))
        .route("/events/exports", post(http::exports_create))
        .route("/events/exports/{export}", get(http::exports_status))
        .route(
            "/events/exports/{export}/download",
            get(http::exports_download),
        )
        .route("/events/ws", get(ws::upgrade))
        .route(
            "/support-grants/{grant}/billing-override",
            patch(http::vendor_billing_override),
        )
        .route("/devices/overview", get(devices::overview))
        .route("/devices", post(devices::create_device))
        .route(
            "/devices/{device}",
            patch(devices::update_device).delete(devices::delete_device),
        )
        .route("/locations", post(devices::create_location))
        .route(
            "/locations/{location}",
            patch(devices::update_location).delete(devices::delete_location),
        )
        .route(
            "/devices/{device}/commands/{command}",
            post(http::vendor_command),
        )
        .route("/devices/{device}/monitoring", get(monitoring::monitoring))
        .route("/operations/{operation}", get(http::vendor_operation))
        .route(
            "/events/configuration",
            put(http::vendor_event_configuration),
        );
    Router::new()
        .route("/api/v1/vendor/metrics", get(http::vendor_metrics))
        .route("/healthz", get(health))
        .route("/api/auth/login", post(http::access_login))
        .route("/api/auth/refresh", post(http::access_refresh))
        .route("/api/v1/auth/context", get(http::access_context))
        .route(
            "/api/v1/vendor/companies",
            get(http::vendor_companies).post(mgmt::companies_create),
        )
        .route(
            "/api/v1/vendor/companies/dashboard",
            get(mgmt::companies_dashboard),
        )
        .route("/api/v1/vendor/companies/health", get(http::vendor_health))
        .route(
            "/api/v1/vendor/companies/{company}",
            patch(mgmt::companies_update),
        )
        .route(
            "/api/v1/vendor/companies/{company}/freeze",
            post(mgmt::companies_freeze),
        )
        .route(
            "/api/v1/vendor/companies/{company}/unfreeze",
            post(mgmt::companies_unfreeze),
        )
        .route(
            "/api/v1/vendor/users",
            get(mgmt::users_list).post(mgmt::users_create),
        )
        .route(
            "/api/v1/vendor/users/{user}",
            get(mgmt::users_detail).patch(mgmt::users_update),
        )
        .route(
            "/api/v1/vendor/users/{user}/resend-credentials",
            post(mgmt::users_resend_credentials),
        )
        .route(
            "/api/v1/vendor/users/{user}/freeze",
            post(mgmt::users_freeze),
        )
        .route(
            "/api/v1/vendor/users/{user}/unfreeze",
            post(mgmt::users_unfreeze),
        )
        .route(
            "/api/v1/vendor/users/{user}/history",
            get(mgmt::users_history),
        )
        .route(
            "/api/v1/vendor/users/{user}/memberships",
            post(mgmt::vendor_membership_create),
        )
        .route(
            "/api/v1/vendor/users/{user}/memberships/{company}",
            patch(mgmt::vendor_membership_update).delete(mgmt::vendor_membership_delete),
        )
        .route(
            "/api/v1/vendor/users/{user}/memberships/{company}/transfer-email",
            post(mgmt::vendor_membership_transfer),
        )
        .route(
            "/api/v1/vendor/users/{user}/memberships/{company}/suspend",
            post(mgmt::vendor_membership_suspend),
        )
        .route(
            "/api/v1/vendor/users/{user}/memberships/{company}/resume",
            post(mgmt::vendor_membership_resume),
        )
        .route(
            "/api/v1/vendor/users/{user}/support-grants",
            post(mgmt::vendor_support_grant_create),
        )
        .route(
            "/api/v1/vendor/users/{user}/support-grants/{grant}",
            patch(mgmt::vendor_support_grant_update).delete(mgmt::vendor_support_grant_revoke),
        )
        .route("/api/v1/statistics/catalog", get(stats::catalog))
        .route("/api/v1/statistics/snapshots", post(stats::snapshot_create))
        .route(
            "/api/v1/statistics/snapshots/{snapshot}/details",
            get(stats::snapshot_details),
        )
        .route(
            "/api/v1/statistics/snapshots/{snapshot}/export",
            get(stats::snapshot_export),
        )
        .nest("/api/v1/companies/{company}", company)
        .fallback(|| async { api::Error::missing() })
        .method_not_allowed_fallback(|| async { api::Error::new(405, "METHOD_NOT_ALLOWED") })
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(middleware::from_fn(response_headers))
        .layer(cors)
        .with_state(app)
}
async fn health(State(app): State<App>) -> api::Result<Response> {
    Ok(crate::application::gateway::health(&app)
        .await?
        .render(&axum::http::HeaderMap::new()))
}
