pub(crate) use crate::domain::access::{GLOBAL, Identity, TENANT, TenantPermission};
use crate::domain::management::{
    GLOBAL_USERS_MANAGE, GrantActivity, company_restriction_json, effective_company_restriction,
    effective_support_permissions, has_dashboard_permission, has_global_permission, is_expired,
    local_today, normalize_support_mode, remaining_ttl_sec, restriction_json, support_grant_status,
    timezone_or_utc,
};
use crate::infrastructure::queries::access as queries;
use crate::{
    application::{Outcome, RequestContext},
    domain::error::{Error, Result},
    infrastructure::support as api,
    state::App,
};
use argon2::{
    Argon2, PasswordHasher, PasswordVerifier,
    password_hash::{PasswordHash, SaltString, rand_core::OsRng},
};
use chrono::{DateTime, NaiveDate, Utc};
use jsonwebtoken::{EncodingKey, Header};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
};
use uuid::Uuid;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccessLock {
    Unlocked,
    Shared,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Account {
    pub(crate) frozen: bool,
    pub(crate) global_permissions: Vec<String>,
    pub(crate) default_company_id: Option<Uuid>,
    pub(crate) email: String,
    restriction_type: Option<String>,
    restriction_reason: Option<String>,
    restricted_at: Option<DateTime<Utc>>,
    restriction_until_at: Option<DateTime<Utc>>,
    support_contact: Option<String>,
    alive: bool,
}

impl Account {
    pub(crate) fn can_browse(&self) -> bool {
        has_dashboard_permission(&self.global_permissions)
    }

    pub(crate) fn can_select_companies(&self) -> bool {
        self.can_browse() || has_global_permission(&self.global_permissions, GLOBAL_USERS_MANAGE)
    }

    pub(crate) fn has_global_permission(&self, permission: &str) -> bool {
        has_global_permission(&self.global_permissions, permission)
    }

    pub(crate) fn restriction(&self) -> Option<Value> {
        self.frozen.then(|| {
            restriction_json(
                self.restriction_type.as_deref().unwrap_or("OTHER"),
                self.restriction_reason.as_deref(),
                self.restricted_at,
                self.restriction_until_at,
                self.support_contact.as_deref(),
            )
        })
    }
}

#[derive(sqlx::FromRow)]
struct Company {
    name: String,
    business_timezone: String,
    restriction: Option<String>,
    restriction_details: Option<Value>,
    vendor_permissions: Vec<String>,
    expires_at: Option<NaiveDate>,
}

#[derive(sqlx::FromRow)]
struct MembershipAccessRow {
    permissions: Vec<String>,
    role: Option<String>,
    manual_state: String,
    expires_at: Option<NaiveDate>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Grant {
    pub(crate) grant_id: Uuid,
    mode: String,
    support_permissions: Vec<String>,
    ticket_reference: Option<String>,
    pub(crate) allow_billing_override: bool,
    granted_by_user_id: Uuid,
    granted_at: DateTime<Utc>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

impl Grant {
    fn status(&self, now: DateTime<Utc>) -> &'static str {
        support_grant_status(self.revoked_at, self.expires_at, now)
    }
}

pub(crate) struct Access {
    company: Company,
    pub(crate) grant: Option<Grant>,
    origins: Vec<&'static str>,
    tenant: BTreeMap<String, BTreeSet<&'static str>>,
    support: BTreeMap<String, BTreeSet<&'static str>>,
    status: &'static str,
    now: DateTime<Utc>,
}

fn add_source(
    sources: &mut BTreeMap<String, BTreeSet<&'static str>>,
    permission: &str,
    source: &'static str,
) {
    sources
        .entry(permission.to_owned())
        .or_default()
        .insert(source);
}

impl Access {
    fn restricted_error(&self) -> Error {
        let details = company_restriction_json(
            self.company.restriction.as_deref(),
            self.company.restriction_details.as_ref(),
        )
        .map_or_else(
            || json!({}),
            |restriction| json!({"restriction": restriction}),
        );
        Error::new(403, "COMPANY_RESTRICTED").details(details)
    }

    pub(crate) fn require(&self, permissions: &[TenantPermission]) -> Result<()> {
        if self.status == "RESTRICTED" {
            return Err(self.restricted_error());
        }
        if permissions
            .iter()
            .all(|p| self.tenant.contains_key(p.name()))
        {
            return Ok(());
        }
        Err(Error::new(403, "PERMISSION_DENIED"))
    }

    pub(crate) fn require_support(&self, permission: &str) -> Result<()> {
        if self.support.contains_key(permission) {
            return Ok(());
        }
        if let Some(grant) = &self.grant {
            match grant.status(self.now) {
                "REVOKED" => return Err(Error::new(403, "SUPPORT_GRANT_REVOKED")),
                "EXPIRED" => return Err(Error::new(403, "SUPPORT_GRANT_EXPIRED")),
                _ => {}
            }
        }
        if self.status == "RESTRICTED" {
            return Err(self.restricted_error());
        }
        Err(Error::new(403, "PERMISSION_DENIED"))
    }

    pub(crate) fn active_company(&self) -> Result<()> {
        if self.company.restriction.is_some() {
            return Err(Error::new(403, "PERMISSION_DENIED"));
        }
        Ok(())
    }

    pub(crate) fn has_tenant_permission(&self, permission: &str) -> bool {
        self.tenant.contains_key(permission)
    }

    pub(crate) fn grant_deadline(&self) -> Option<DateTime<Utc>> {
        self.grant
            .as_ref()
            .filter(|g| g.status(self.now) == "ACTIVE")
            .and_then(|g| g.expires_at)
    }

    fn dto(&self, company_id: Uuid) -> Result<(String, Value, crate::application::CachePolicy)> {
        let grant = self.grant.as_ref().map(|g| {
            let status = g.status(self.now);
            let activity = if status == "ACTIVE" {
                GrantActivity::Active
            } else {
                GrantActivity::Inactive
            };
            let remaining = json!(remaining_ttl_sec(g.expires_at, self.now, activity));
            json!({
                "grant_id": g.grant_id,
                "status": status,
                "mode": normalize_support_mode(&g.mode),
                "support_permissions": effective_support_permissions(&g.mode, &g.support_permissions),
                "ticket_reference": g.ticket_reference,
                "allow_billing_override": g.allow_billing_override,
                "granted_by_user_id": g.granted_by_user_id,
                "granted_at": g.granted_at,
                "expires_at": g.expires_at,
                "remaining_ttl_sec": remaining,
                "revoked_at": g.revoked_at,
            })
        });
        let sources: BTreeMap<String, Vec<&'static str>> = self
            .tenant
            .iter()
            .chain(self.support.iter())
            .map(|(permission, origins)| {
                (
                    permission.clone(),
                    origins.iter().copied().collect::<Vec<&'static str>>(),
                )
            })
            .collect();
        let mut dto = json!({
            "company_id":company_id,"company_name":self.company.name,
            "company_status": if self.company.restriction.is_some() {"RESTRICTED"} else {"ACTIVE"},
            "access_status":self.status,"active_origins":self.origins,
            "restriction": company_restriction_json(
                self.company.restriction.as_deref(),
                self.company.restriction_details.as_ref()
            ),
            "tenant_permissions":self.tenant.keys().collect::<Vec<_>>(),
            "support_permissions":self.support.keys().collect::<Vec<_>>(),"permission_sources":sources,
            "support_grant":grant
        });
        let mut stable = dto.clone();
        if let Some(grant) = stable["support_grant"].as_object_mut() {
            grant.remove("remaining_ttl_sec");
        }
        let revision = api::sha(api::canonical(&stable)?);
        dto["revision"] = json!(revision);
        dto["server_time"] = json!(self.now);
        Ok((
            format!("\"{revision}\""),
            dto,
            if self.grant_deadline().is_some() {
                crate::application::CachePolicy::AlwaysFresh
            } else {
                crate::application::CachePolicy::Conditional
            },
        ))
    }
}

pub(crate) async fn account(
    conn: &mut PgConnection,
    id: &Identity,
    lock: AccessLock,
) -> Result<Account> {
    if id.exp <= Utc::now().timestamp() as usize {
        return Err(Error::new(401, "TOKEN_EXPIRED"));
    }
    let query = if lock == AccessLock::Shared {
        queries::ACCOUNT_SELECT_ACCOUNTS
    } else {
        queries::ACCOUNT_SELECT_ACCOUNTS_2
    };
    let account: Account = sqlx::query_as(query)
        .bind(id.sub)
        .bind(id.sid)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::new(401, "SESSION_REVOKED"))?;
    if account.frozen {
        let details = account.restriction().map_or_else(
            || json!({}),
            |restriction| json!({"restriction": restriction}),
        );
        return Err(Error::new(403, "ACCOUNT_FROZEN").details(details));
    }
    if !account.alive {
        return Err(Error::new(401, "SESSION_REVOKED"));
    }
    Ok(account)
}

fn shared(query: &str, lock: AccessLock) -> String {
    if lock == AccessLock::Shared {
        format!("{query} FOR SHARE")
    } else {
        query.into()
    }
}

pub(crate) async fn access(
    conn: &mut PgConnection,
    who: &Identity,
    company: Uuid,
    lock: AccessLock,
) -> Result<Access> {
    let account = account(conn, who, lock).await?;
    let mut company_row: Company = sqlx::query_as(&shared(queries::ACCESS_SELECT_COMPANIES, lock))
        .bind(company)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Error::new(403, "COMPANY_ACCESS_DENIED"))?;
    let now: DateTime<Utc> = sqlx::query_scalar(queries::ACCESS_SELECT_TRANSACTION)
        .fetch_one(&mut *conn)
        .await?;
    let today = local_today(timezone_or_utc(&company_row.business_timezone), now);
    let effective_restriction = effective_company_restriction(
        company_row.restriction.as_deref(),
        company_row.expires_at,
        today,
    )
    .map(str::to_owned);
    if effective_restriction != company_row.restriction {
        company_row.restriction = effective_restriction;
        company_row.restriction_details = None;
    }
    let membership: Option<MembershipAccessRow> =
        sqlx::query_as(&shared(queries::ACCESS_SELECT_MEMBERSHIPS, lock))
            .bind(who.sub)
            .bind(company)
            .fetch_optional(&mut *conn)
            .await?;
    let direct = if let Some(MembershipAccessRow {
        mut permissions,
        role,
        manual_state,
        expires_at,
    }) = membership
    {
        if manual_state == "ACTIVE" && !is_expired(expires_at, today) {
            if let Some(role) = role {
                let role_permissions: Vec<String> =
                    sqlx::query_scalar(&shared(queries::ACCESS_SELECT_TENANT_ROLES, lock))
                        .bind(company)
                        .bind(role)
                        .fetch_one(&mut *conn)
                        .await?;
                permissions.extend(role_permissions);
            }
            Some(permissions)
        } else {
            None
        }
    } else {
        None
    };
    let grant: Option<Grant> = sqlx::query_as(&shared(queries::ACCESS_SELECT_SUPPORT_GRANTS, lock))
        .bind(company)
        .bind(who.sub)
        .fetch_optional(&mut *conn)
        .await?;
    let active = grant.as_ref().filter(|g| g.status(now) == "ACTIVE");
    let vendor = account.can_browse();
    if direct.is_none() && !vendor && active.is_none() {
        let code = match grant.as_ref().map(|g| g.status(now)) {
            Some("EXPIRED") => "SUPPORT_GRANT_EXPIRED",
            Some("REVOKED") => "SUPPORT_GRANT_REVOKED",
            _ => "COMPANY_ACCESS_DENIED",
        };
        return Err(Error::new(403, code));
    }
    let mut origins = Vec::new();
    if direct.is_some() {
        origins.push("DIRECT_MEMBERSHIP");
    }
    if vendor {
        origins.push("VENDOR_GLOBAL");
    }
    if active.is_some() {
        origins.push("SUPPORT_GRANT");
    }
    let policy = crate::domain::policy::grant_policy(
        company_row.restriction.as_deref(),
        match active {
            None => crate::domain::policy::GrantState::Inactive,
            Some(g) if g.allow_billing_override => {
                crate::domain::policy::GrantState::BillingOverride
            }
            Some(_) => crate::domain::policy::GrantState::Active,
        },
    );
    let status = policy.status;
    let grant_permissions = (policy.tenant, policy.support);
    let (mut tenant, mut support) = (BTreeMap::new(), BTreeMap::new());
    if status == "ACTIVE" && vendor {
        for permission in company_row
            .vendor_permissions
            .iter()
            .filter(|permission| TENANT.contains(&permission.as_str()))
        {
            add_source(&mut tenant, permission, "VENDOR_GLOBAL");
        }
    }
    if let Some(grant) = active {
        for permission in grant_permissions.0.iter() {
            add_source(&mut tenant, permission, "SUPPORT_GRANT");
        }
        let stored = effective_support_permissions(&grant.mode, &grant.support_permissions);
        for permission in grant_permissions
            .1
            .iter()
            .filter(|permission| stored.iter().any(|value| value == *permission))
        {
            add_source(&mut support, permission, "SUPPORT_GRANT");
        }
    }
    if status == "ACTIVE" {
        for permission in direct
            .unwrap_or_default()
            .into_iter()
            .filter(|permission| TENANT.contains(&permission.as_str()))
        {
            add_source(&mut tenant, &permission, "DIRECT_MEMBERSHIP");
        }
    }
    Ok(Access {
        company: company_row,
        grant,
        origins,
        tenant,
        support,
        status,
        now,
    })
}

pub(crate) async fn context(app: App, context: RequestContext) -> Result<Outcome> {
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let a = account(&mut tx, &who, AccessLock::Shared).await?;
    let companies: Vec<Value> = sqlx::query_scalar(queries::CONTEXT_SELECT_MEMBERSHIPS)
        .bind(who.sub)
        .fetch_all(&mut *tx)
        .await?;
    let default_company_id = match a.default_company_id {
        Some(company_id) => {
            let accessible: bool = sqlx::query_scalar(queries::CONTEXT_SELECT_DEFAULT_ACCESSIBLE)
                .bind(who.sub)
                .bind(company_id)
                .bind(a.can_browse())
                .fetch_one(&mut *tx)
                .await?;
            accessible.then_some(company_id)
        }
        None => None,
    };
    let result = json!({"user_id":who.sub,"server_time":Utc::now(),"global_permissions":a.global_permissions.iter().filter(|p| GLOBAL.contains(&p.as_str())).collect::<Vec<_>>(),
        "default_company_id":default_company_id,"can_browse_all_companies":a.can_browse(),"member_companies":companies});
    tx.commit().await?;
    Ok(Outcome::Json(result))
}

pub(crate) async fn company_access(
    app: App,
    company: String,
    context: RequestContext,
) -> Result<Outcome> {
    let company = Uuid::parse_str(&company).map_err(|_| Error::missing())?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let access = access(&mut tx, &who, company, AccessLock::Shared).await?;
    let (tag, body, policy) = access.dto(company)?;
    tx.commit().await?;
    Ok(Outcome::cached(&tag, body, policy))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Login {
    email: String,
    password: String,
}

#[derive(sqlx::FromRow)]
struct LoginAccountRow {
    frozen: bool,
    password_hash: String,
    restriction_type: Option<String>,
    restriction_reason: Option<String>,
    restricted_at: Option<DateTime<Utc>>,
    restriction_until_at: Option<DateTime<Utc>>,
    support_contact: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Refresh {
    refresh_token: String,
}

pub(crate) fn password_hash(password: &str) -> anyhow::Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
        .map(|hash| hash.to_string())
        .map_err(|e| anyhow::anyhow!("{e}"))
}

fn token_pair(app: &App, account: Uuid, session: Uuid, refresh: &str) -> Result<Outcome> {
    let claims = json!({"sub":account,"sid":session,"exp":Utc::now().timestamp() + 900,"iss":"control","aud":"control-api"});
    let jwt = jsonwebtoken::encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(&app.jwt_key),
    )
    .map_err(|_| Error::internal())?;
    Ok(Outcome::Json(
        json!({"access_token":jwt,"refresh_token":refresh}),
    ))
}

fn refresh_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(crate) async fn login(app: App, peer: SocketAddr, data: Result<Login>) -> Result<Outcome> {
    let Login { email, password } = data.map_err(|_| Error::new(400, "REQUEST_INVALID"))?;
    let email = email.trim().to_lowercase();
    if email.len() > 320
        || email.chars().any(|c| c.is_whitespace() || c.is_control())
        || email.matches('@').count() != 1
        || !email.split_once('@').is_some_and(|(u, d)| {
            !u.is_empty() && d.split('.').count() > 1 && d.split('.').all(|part| !part.is_empty())
        })
        || password.is_empty()
        || password.len() > 1024
    {
        return Err(Error::new(400, "REQUEST_INVALID"));
    }
    let bucket = api::sha(peer.ip().to_string());
    let attempts: i32 = sqlx::query_scalar(queries::LOGIN_INSERT_LOGIN_LIMITS)
        .bind(bucket)
        .fetch_one(&app.pool)
        .await?;
    if attempts > 30 {
        return Err(Error::new(429, "RATE_LIMITED"));
    }
    let row: Option<(Uuid, String)> = sqlx::query_as(queries::LOGIN_SELECT_ACCOUNTS)
        .bind(email)
        .fetch_optional(&app.pool)
        .await?;
    let hash = row
        .as_ref()
        .map(|(_, h)| h.clone())
        .unwrap_or_else(|| app.dummy_hash.clone());
    let permit = std::sync::Arc::clone(&app.password_checks)
        .acquire_owned()
        .await
        .map_err(|_| Error::unavailable())?;
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        PasswordHash::new(&hash).is_ok_and(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
    })
    .await
    .map_err(|_| Error::internal())?;
    let (user, previous_hash) = row
        .filter(|_| valid)
        .ok_or_else(|| Error::new(401, "INVALID_CREDENTIALS"))?;
    let mut tx = app.pool.begin().await?;
    let current: Option<LoginAccountRow> = sqlx::query_as(queries::LOGIN_SELECT_ACCOUNTS_2)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await?;
    let LoginAccountRow {
        frozen,
        restriction_type,
        restriction_reason,
        restricted_at,
        restriction_until_at,
        support_contact,
        ..
    } = current
        .filter(|row| row.password_hash == previous_hash)
        .ok_or_else(|| Error::new(401, "INVALID_CREDENTIALS"))?;
    if frozen {
        let restriction = restriction_json(
            restriction_type.as_deref().unwrap_or("OTHER"),
            restriction_reason.as_deref(),
            restricted_at,
            restriction_until_at,
            support_contact.as_deref(),
        );
        return Err(Error::new(403, "ACCOUNT_FROZEN").details(json!({"restriction": restriction})));
    }
    let session = Uuid::new_v4();
    let refresh = refresh_secret();
    sqlx::query(queries::LOGIN_INSERT_SESSIONS)
        .bind(session)
        .bind(user)
        .bind(api::sha(&refresh))
        .execute(&mut *tx)
        .await?;
    sqlx::query(queries::LOGIN_UPDATE_LAST_LOGIN)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let response = token_pair(&app, user, session, &refresh)?;
    tx.commit().await?;
    Ok(response)
}

pub(crate) async fn refresh(app: App, data: Result<Refresh>) -> Result<Outcome> {
    let rejected = || Outcome::Reply {
        code: 401,
        value: json!({"error":"invalid_grant","error_description":"Refresh token is expired or revoked"}),
        replayed: crate::application::ReplayStatus::Original,
    };
    let Ok(data) = data else {
        return Ok(rejected());
    };
    if data.refresh_token.is_empty() || data.refresh_token.len() > 256 {
        return Ok(rejected());
    }
    let hash = api::sha(data.refresh_token);
    let mut tx = app.pool.begin().await?;
    let row: Option<(Uuid, Uuid, bool)> = sqlx::query_as(queries::REFRESH_SELECT_SESSIONS)
        .bind(hash)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((session, user, frozen)) = row else {
        return Ok(rejected());
    };
    if frozen {
        return Ok(rejected());
    }
    let refresh = refresh_secret();
    sqlx::query(queries::REFRESH_UPDATE_SESSIONS)
        .bind(session)
        .bind(api::sha(&refresh))
        .execute(&mut *tx)
        .await?;
    let response = token_pair(&app, user, session, &refresh)?;
    tx.commit().await?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(global_permissions: &[&str]) -> Account {
        Account {
            frozen: false,
            global_permissions: global_permissions
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
            default_company_id: None,
            email: "user@example.test".to_owned(),
            restriction_type: Some("SECURITY_COMPROMISE".to_owned()),
            restriction_reason: Some("reason".to_owned()),
            restricted_at: None,
            restriction_until_at: None,
            support_contact: Some("security@example.test".to_owned()),
            alive: true,
        }
    }

    #[test]
    fn global_user_management_does_not_imply_vendor_browse() {
        let manager = account(&["GLOBAL_USERS_MANAGE"]);
        assert!(!manager.can_browse());
        assert!(manager.can_select_companies());

        let monitor = account(&["COMPANIES_MONITOR"]);
        assert!(monitor.can_browse());
        assert!(monitor.can_select_companies());
    }

    #[test]
    fn frozen_account_restriction_includes_details() {
        let mut frozen = account(&[]);
        frozen.frozen = true;
        assert_eq!(
            frozen.restriction().unwrap()["type"],
            json!("SECURITY_COMPROMISE")
        );
        assert_eq!(
            frozen.restriction().unwrap()["support_contact"],
            json!("security@example.test")
        );
    }

    #[test]
    fn restricted_access_errors_include_restriction_details() {
        let access = Access {
            company: Company {
                name: "Company".to_owned(),
                business_timezone: "UTC".to_owned(),
                restriction: Some("BILLING_DEBT".to_owned()),
                restriction_details: Some(json!({"reason": "overdue"})),
                vendor_permissions: Vec::new(),
                expires_at: None,
            },
            grant: None,
            origins: Vec::new(),
            tenant: BTreeMap::new(),
            support: BTreeMap::new(),
            status: "RESTRICTED",
            now: DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        let tenant_error = access.require(&[TenantPermission::EventsRead]).unwrap_err();
        assert_eq!(tenant_error.code, "COMPANY_RESTRICTED");
        assert_eq!(
            tenant_error.details["restriction"]["type"],
            json!("BILLING_DEBT")
        );
        assert_eq!(
            tenant_error.details["restriction"]["reason"],
            json!("overdue")
        );
        let support_error = access.require_support("DEVICE_DIAGNOSTICS").unwrap_err();
        assert_eq!(support_error.code, "COMPANY_RESTRICTED");
        assert_eq!(
            support_error.details["restriction"]["type"],
            json!("BILLING_DEBT")
        );
    }

    #[test]
    fn permission_sources_collect_all_origins_deterministically() {
        let access = Access {
            company: Company {
                name: "Company".to_owned(),
                business_timezone: "UTC".to_owned(),
                restriction: None,
                restriction_details: None,
                vendor_permissions: Vec::new(),
                expires_at: None,
            },
            grant: None,
            origins: vec!["DIRECT_MEMBERSHIP", "VENDOR_GLOBAL", "SUPPORT_GRANT"],
            tenant: BTreeMap::from([(
                "EVENTS_READ".to_owned(),
                BTreeSet::from(["DIRECT_MEMBERSHIP", "VENDOR_GLOBAL", "SUPPORT_GRANT"]),
            )]),
            support: BTreeMap::from([(
                "DEVICE_DIAGNOSTICS".to_owned(),
                BTreeSet::from(["SUPPORT_GRANT"]),
            )]),
            status: "ACTIVE",
            now: DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        let (_, body, _) = access.dto(Uuid::from_u128(1)).unwrap();
        assert_eq!(
            body["permission_sources"]["EVENTS_READ"],
            json!(["DIRECT_MEMBERSHIP", "SUPPORT_GRANT", "VENDOR_GLOBAL"])
        );
        assert_eq!(
            body["permission_sources"]["DEVICE_DIAGNOSTICS"],
            json!(["SUPPORT_GRANT"])
        );
        assert_eq!(body["tenant_permissions"], json!(["EVENTS_READ"]));
        assert_eq!(body["support_permissions"], json!(["DEVICE_DIAGNOSTICS"]));
    }
}
