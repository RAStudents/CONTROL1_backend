use super::{
    ActiveGrantListRow, CompanyRow, CompanySnapshot, GrantDetailsRow, IdempotencyKey,
    MemberListRow, MembershipActivation, MembershipRow, UserEvent, UserRow, account_frozen_target,
    active_grant_details, authenticated_account, company_access, enqueue_credentials,
    ensure_employee_capacity, fetch_now, find_saved_idempotency, idempotency_key,
    insert_pending_account, load_user_by_email_for_update, load_user_by_id,
    load_user_by_id_for_update, lock_company, lock_idempotency, parse_company_id,
    parse_company_path, parse_expires_at, parse_user_path, privilege_escalation, read_company,
    record_user_event, request_hash, require_global_admin, role_permissions, saved_outcome,
    self_modification_forbidden, state_conflict, store_idempotency, user_not_found,
    validation_error,
};
use crate::application::access::{
    Access,
    TenantPermission::{UsersManage, UsersRead},
};
use crate::application::{Outcome, ReplayStatus, RequestContext};
use crate::domain::access::TENANT;
use crate::domain::error::{Error, Result};
use crate::domain::management::{
    ACCOUNT_CREATED_EVENT, company_status, effective_company_restriction, effective_state,
    has_dashboard_permission, has_permission, is_expired, local_today, membership_is_active,
    normalize_email, normalize_support_mode, normalize_tenant_permissions, remaining_ttl_sec,
    support_permissions_with_fallback, timezone_or_utc,
};
use crate::domain::policy::{GrantState, grant_policy};
use crate::infrastructure::queries::management as queries;
use crate::state::App;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

const CREATE_ENDPOINT: &str = "POST /api/v1/companies/{company_id}/users";
const TRANSFER_ENDPOINT: &str =
    "POST /api/v1/companies/{company_id}/users/{user_id}/transfer-email";
const VENDOR_CREATE_ENDPOINT: &str = "POST /api/v1/vendor/users/{user_id}/memberships";
const VENDOR_TRANSFER_ENDPOINT: &str =
    "POST /api/v1/vendor/users/{user_id}/memberships/{company_id}/transfer-email";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCompanyMemberRequest {
    email: Option<String>,
    full_name: Option<String>,
    position: Option<String>,
    expires_at: Option<String>,
    tenant_permissions: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCompanyMemberRequest {
    full_name: Option<String>,
    position: Option<String>,
    expires_at: Option<String>,
    clear_expires_at: Option<bool>,
    tenant_permissions: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransferMembershipRequest {
    target_email: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateGlobalMembershipRequest {
    company_id: Option<String>,
    full_name: Option<String>,
    position: Option<String>,
    expires_at: Option<String>,
    tenant_permissions: Option<Vec<String>>,
}

pub(crate) struct MemberFields {
    pub(crate) full_name: String,
    pub(crate) position: Option<String>,
    pub(crate) expires_at: Option<NaiveDate>,
    pub(crate) tenant_permissions: Vec<String>,
}

struct TransferFields {
    target_email: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdminStatus {
    Admin,
    Member,
}

#[derive(Clone, Copy)]
enum MembershipActivity {
    Active,
    Inactive,
}

#[derive(Clone, Copy)]
enum MembershipScope<'a> {
    Company { access: Option<&'a Access> },
    Vendor,
}

impl MembershipScope<'_> {
    fn protects_self(self) -> bool {
        matches!(self, Self::Company { .. })
    }

    fn is_vendor(self) -> bool {
        matches!(self, Self::Vendor)
    }

    fn allows_new_permission(self, permission: &str) -> bool {
        match self {
            Self::Company { access } => {
                access.is_some_and(|value| value.has_tenant_permission(permission))
            }
            Self::Vendor => true,
        }
    }
}

#[derive(Clone, Copy)]
struct MembershipTarget<'a> {
    actor_id: Uuid,
    actor_email: &'a str,
    company: &'a CompanyRow,
    target_id: Uuid,
}

struct MembershipUpdate<'a> {
    target: MembershipTarget<'a>,
    request: UpdateCompanyMemberRequest,
    today: NaiveDate,
    now: DateTime<Utc>,
}

struct MemberJsonInput<'a> {
    account: &'a MemberAccountSnapshot,
    membership: &'a MembershipRow,
    role_permissions: &'a [String],
    company: &'a CompanyRow,
    grant: Option<&'a GrantDetailsRow>,
    today: NaiveDate,
}

struct GlobalMembershipView<'a> {
    membership: &'a MembershipRow,
    role_permissions: &'a [String],
    company: &'a CompanyRow,
    today: NaiveDate,
    active_employees_count: i32,
}

fn text_field(
    raw: Option<String>,
    max_chars: usize,
    field: &'static str,
    invalid: &mut Vec<&'static str>,
) -> Option<String> {
    match raw {
        None => {
            invalid.push(field);
            None
        }
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() || trimmed.chars().count() > max_chars {
                invalid.push(field);
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    }
}

fn normalized_position(raw: Option<String>, invalid: &mut Vec<&'static str>) -> Option<String> {
    raw.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.chars().count() > 200 {
            invalid.push("position");
            None
        } else if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

fn normalized_expires_new(
    raw: Option<String>,
    today: NaiveDate,
    invalid: &mut Vec<&'static str>,
) -> Option<NaiveDate> {
    raw.and_then(|value| match parse_expires_at(&value) {
        Some(date) if date >= today => Some(date),
        Some(_) => {
            invalid.push("expires_at");
            None
        }
        None => {
            invalid.push("expires_at");
            None
        }
    })
}

pub(crate) fn normalize_create_member_fields(
    full_name: Option<String>,
    position: Option<String>,
    expires_at: Option<String>,
    tenant_permissions: Option<Vec<String>>,
    today: NaiveDate,
) -> Result<MemberFields> {
    let mut invalid = Vec::new();
    let full_name = text_field(full_name, 200, "full_name", &mut invalid);
    let position = normalized_position(position, &mut invalid);
    let expires_at = normalized_expires_new(expires_at, today, &mut invalid);
    let tenant_permissions = match tenant_permissions {
        Some(values) => match normalize_tenant_permissions(&values) {
            Some(permissions) => Some(permissions),
            None => {
                invalid.push("tenant_permissions");
                None
            }
        },
        None => {
            invalid.push("tenant_permissions");
            None
        }
    };
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    Ok(MemberFields {
        full_name: full_name.ok_or_else(Error::internal)?,
        position,
        expires_at,
        tenant_permissions: tenant_permissions.ok_or_else(Error::internal)?,
    })
}

fn normalize_transfer(target_email: Option<String>) -> Result<TransferFields> {
    let Some(raw) = target_email else {
        return Err(validation_error(&["target_email"]));
    };
    let target_email = normalize_email(&raw).ok_or_else(|| validation_error(&["target_email"]))?;
    Ok(TransferFields { target_email })
}

pub(crate) fn direct_permissions(
    permissions: &[String],
    role_permissions: &[String],
) -> Vec<String> {
    crate::application::management::canonical_tenant_permissions(
        permissions.iter().chain(role_permissions.iter()),
    )
}

#[derive(Clone)]
struct MemberAccountSnapshot {
    user_id: Uuid,
    email: String,
    frozen: bool,
    last_login_at: Option<DateTime<Utc>>,
    global_permissions: Vec<String>,
}

impl MemberAccountSnapshot {
    fn from_user(user: &UserRow) -> Self {
        Self {
            user_id: user.id,
            email: user.email.clone(),
            frozen: user.frozen,
            last_login_at: user.last_login_at,
            global_permissions: user.global_permissions.clone(),
        }
    }

    fn from_list(row: &MemberListRow) -> Self {
        Self {
            user_id: row.user_id,
            email: row.email.clone(),
            frozen: row.frozen,
            last_login_at: row.last_login_at,
            global_permissions: row.global_permissions.clone(),
        }
    }
}

fn add_source(
    sources: &mut BTreeMap<String, Vec<&'static str>>,
    permission: &str,
    source: &'static str,
) {
    let entry = sources.entry(permission.to_owned()).or_default();
    if !entry.contains(&source) {
        entry.push(source);
    }
}

fn member_sources_and_origins(
    input: &MemberJsonInput<'_>,
    direct: &[String],
) -> (Vec<&'static str>, BTreeMap<String, Vec<&'static str>>) {
    let MemberJsonInput {
        account,
        membership,
        company,
        grant,
        today,
        ..
    } = input;
    let mut origins = Vec::new();
    let mut sources: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    if account.frozen {
        return (origins, sources);
    }
    let direct_active =
        membership_is_active(&membership.manual_state, membership.expires_at, *today);
    if direct_active {
        origins.push("DIRECT_MEMBERSHIP");
        for permission in direct {
            add_source(&mut sources, permission, "DIRECT_MEMBERSHIP");
        }
    }
    if has_dashboard_permission(&account.global_permissions) {
        origins.push("VENDOR_GLOBAL");
        if company.restriction.is_none() {
            for permission in &company.vendor_permissions {
                if TENANT.contains(&permission.as_str()) {
                    add_source(&mut sources, permission, "VENDOR_GLOBAL");
                }
            }
        }
    }
    if has_dashboard_permission(&account.global_permissions) {
        for permission in
            crate::application::management::public_global_permissions(&account.global_permissions)
        {
            add_source(&mut sources, &permission, "VENDOR_GLOBAL");
        }
    }
    if let Some(grant) = grant {
        origins.push("SUPPORT_GRANT");
        let state = if grant.allow_billing_override {
            GrantState::BillingOverride
        } else {
            GrantState::Active
        };
        let policy = grant_policy(company.restriction.as_deref(), state);
        let stored = crate::domain::management::support_permissions_with_fallback(
            &grant.support_permissions,
        );
        for permission in policy.tenant {
            add_source(&mut sources, permission, "SUPPORT_GRANT");
        }
        for permission in policy.support {
            if stored.iter().any(|value| value == permission) {
                add_source(&mut sources, permission, "SUPPORT_GRANT");
            }
        }
    }
    (origins, sources)
}

fn company_member_json(input: &MemberJsonInput<'_>) -> Value {
    let direct = direct_permissions(&input.membership.permissions, input.role_permissions);
    let (origins, sources) = member_sources_and_origins(input, &direct);
    let expired = is_expired(input.membership.expires_at, input.today);
    json!({
        "user_id": input.account.user_id,
        "email": input.account.email,
        "full_name": input.membership.full_name,
        "position": input.membership.position,
        "account_status": crate::domain::management::account_status(input.account.frozen),
        "last_login_at": input.account.last_login_at,
        "manual_state": input.membership.manual_state,
        "effective_state": effective_state(&input.membership.manual_state, expired),
        "is_expired": expired,
        "expires_at": input.membership.expires_at,
        "tenant_permissions": direct,
        "active_origins": origins,
        "permission_sources": sources,
    })
}

fn global_membership_json(view: &GlobalMembershipView<'_>) -> Value {
    let direct = direct_permissions(&view.membership.permissions, view.role_permissions);
    let expired = is_expired(view.membership.expires_at, view.today);
    let status = effective_company_restriction(
        view.company.restriction.as_deref(),
        view.company.expires_at,
        view.today,
    );
    json!({
        "company_id": view.company.id,
        "company_name": view.company.name,
        "company_status": company_status(status),
        "full_name": view.membership.full_name,
        "position": view.membership.position,
        "manual_state": view.membership.manual_state,
        "effective_state": effective_state(&view.membership.manual_state, expired),
        "is_expired": expired,
        "expires_at": view.membership.expires_at,
        "business_timezone": view.company.business_timezone,
        "active_employees_count": view.active_employees_count,
        "max_employees": view.company.max_employees,
        "tenant_permissions": direct,
    })
}

pub(crate) fn is_admin(
    permissions: &[String],
    manual_state: &str,
    expires_at: Option<NaiveDate>,
    user: &UserRow,
) -> AdminStatus {
    if manual_state == "ACTIVE"
        && expires_at.is_none()
        && !user.frozen
        && has_permission(permissions, "USERS_MANAGE")
    {
        AdminStatus::Admin
    } else {
        AdminStatus::Member
    }
}

async fn protect_last_admin(
    conn: &mut sqlx::PgConnection,
    company_id: Uuid,
    user_id: Uuid,
    before: AdminStatus,
    after: AdminStatus,
) -> Result<()> {
    if before == AdminStatus::Admin && after == AdminStatus::Member {
        let others: i32 = sqlx::query_scalar(queries::MEMBERSHIP_OTHER_ADMIN_COUNT)
            .bind(company_id)
            .bind(user_id)
            .fetch_one(&mut *conn)
            .await?;
        if others == 0 {
            return Err(state_conflict());
        }
    }
    Ok(())
}

fn membership_activity(
    manual_state: &str,
    expires_at: Option<NaiveDate>,
    today: NaiveDate,
) -> MembershipActivity {
    if membership_is_active(manual_state, expires_at, today) {
        MembershipActivity::Active
    } else {
        MembershipActivity::Inactive
    }
}

async fn employee_limit(
    conn: &mut sqlx::PgConnection,
    company: &CompanyRow,
    today: NaiveDate,
    old_activity: MembershipActivity,
    new_activity: MembershipActivity,
) -> Result<()> {
    let activation = if matches!(old_activity, MembershipActivity::Inactive)
        && matches!(new_activity, MembershipActivity::Active)
    {
        MembershipActivation::NewlyActive
    } else {
        MembershipActivation::Unchanged
    };
    ensure_employee_capacity(conn, company, today, activation).await
}

pub(crate) async fn company_member_response(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
    company_id: Uuid,
    company: &CompanyRow,
    now: DateTime<Utc>,
) -> Result<Value> {
    let membership: MembershipRow = sqlx::query_as(queries::MEMBERSHIP_SELECT_FOR_UPDATE)
        .bind(user_id)
        .bind(company_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(user_not_found)?;
    let user = load_user_by_id(conn, user_id).await?;
    let account = MemberAccountSnapshot::from_user(&user);
    let role_perms = role_permissions(conn, company_id, membership.role.as_deref()).await?;
    let grant = active_grant_details(conn, user_id, company_id).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    Ok(company_member_json(&MemberJsonInput {
        account: &account,
        membership: &membership,
        role_permissions: &role_perms,
        company,
        grant: grant.as_ref(),
        today,
    }))
}

pub(crate) async fn global_membership_response(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
    company: &CompanyRow,
    now: DateTime<Utc>,
) -> Result<Value> {
    let membership: MembershipRow = sqlx::query_as(queries::MEMBERSHIP_SELECT_FOR_UPDATE)
        .bind(user_id)
        .bind(company.id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(user_not_found)?;
    let _account = load_user_by_id(conn, user_id).await?;
    let role_perms = role_permissions(conn, company.id, membership.role.as_deref()).await?;
    let _grant = active_grant_details(conn, user_id, company.id).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    let active_count: i32 = sqlx::query_scalar(queries::MEMBERSHIP_ACTIVE_COUNT)
        .bind(company.id)
        .bind(today)
        .fetch_one(&mut *conn)
        .await?;
    Ok(global_membership_json(&GlobalMembershipView {
        membership: &membership,
        role_permissions: &role_perms,
        company,
        today,
        active_employees_count: active_count,
    }))
}

async fn load_membership_for_update(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
    company_id: Uuid,
) -> Result<MembershipRow> {
    sqlx::query_as(queries::MEMBERSHIP_SELECT_FOR_UPDATE)
        .bind(user_id)
        .bind(company_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(user_not_found)
}

async fn attach_or_create_account(
    conn: &mut sqlx::PgConnection,
    email: &str,
) -> Result<(Uuid, bool)> {
    if let Some(user) = load_user_by_email_for_update(conn, email).await? {
        if user.frozen {
            return Err(account_frozen_target(&user));
        }
        return Ok((user.id, false));
    }
    let candidate = Uuid::new_v4();
    if insert_pending_account(conn, candidate, email, None, &[]).await? {
        return Ok((candidate, true));
    }
    let user = load_user_by_email_for_update(conn, email)
        .await?
        .ok_or_else(Error::internal)?;
    if user.frozen {
        return Err(account_frozen_target(&user));
    }
    Ok((user.id, false))
}

pub(crate) async fn company_users(
    app: App,
    company_path: String,
    context: RequestContext,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let _account = authenticated_account(&mut tx, &who).await?;
    let company = read_company(&mut tx, company_id).await?;
    let _access = company_access(&mut tx, &who, company_id, &[UsersRead]).await?;
    let now = fetch_now(&mut tx).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    let rows: Vec<MemberListRow> = sqlx::query_as(queries::COMPANY_MEMBERS_LIST)
        .bind(company_id)
        .fetch_all(&mut *tx)
        .await?;
    let grants: Vec<ActiveGrantListRow> = sqlx::query_as(queries::COMPANY_ACTIVE_SUPPORT_GRANTS)
        .bind(company_id)
        .fetch_all(&mut *tx)
        .await?;
    let mut grant_map: HashMap<Uuid, GrantDetailsRow> = HashMap::new();
    for grant in &grants {
        grant_map
            .entry(grant.user_id)
            .or_insert_with(|| GrantDetailsRow {
                support_permissions: grant.support_permissions.clone(),
                allow_billing_override: grant.allow_billing_override,
            });
    }
    let mut members = Vec::with_capacity(rows.len());
    for row in &rows {
        let membership = MembershipRow {
            full_name: row.full_name.clone(),
            position: row.position.clone(),
            manual_state: row.manual_state.clone(),
            expires_at: row.expires_at,
            permissions: row.permissions.clone(),
            role: row.role.clone(),
        };
        let account = MemberAccountSnapshot::from_list(row);
        let grant = grant_map.get(&row.user_id);
        members.push(company_member_json(&MemberJsonInput {
            account: &account,
            membership: &membership,
            role_permissions: &row.role_permissions,
            company: &company,
            grant,
            today,
        }));
    }
    let active_support_grants: Vec<Value> = grants
        .iter()
        .map(|grant| {
            let active =
                grant.expires_at.is_none() || grant.expires_at.is_some_and(|value| value > now);
            json!({
                "grant_id": grant.grant_id,
                "user_id": grant.user_id,
                "email": grant.email,
                "mode": normalize_support_mode(&grant.mode),
                "support_permissions": support_permissions_with_fallback(
                    &grant.support_permissions
                ),
                "ticket_reference": grant.ticket_reference,
                "allow_billing_override": grant.allow_billing_override,
                "granted_by_user_id": grant.granted_by_user_id,
                "granted_by_email": grant.granted_by_email,
                "granted_at": grant.granted_at,
                "expires_at": grant.expires_at,
                "remaining_ttl_sec": if grant.expires_at.is_none() {
                    Value::Null
                } else {
                    json!(remaining_ttl_sec(grant.expires_at, now, active).unwrap_or(0))
                },
            })
        })
        .collect();
    let active_count: i32 = sqlx::query_scalar(queries::MEMBERSHIP_ACTIVE_COUNT)
        .bind(company_id)
        .bind(today)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Outcome::Json(json!({
        "company_id": company_id,
        "business_timezone": company.business_timezone,
        "active_employees_count": active_count,
        "max_employees": company.max_employees,
        "members": members,
        "active_support_grants": active_support_grants,
    })))
}

pub(crate) async fn company_create_member(
    app: App,
    company_path: String,
    context: RequestContext,
    body: Result<CreateCompanyMemberRequest>,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    let key = idempotency_key(&context)?;
    let request = body?;
    let company = lock_company(&mut tx, company_id).await?;
    let access = company_access(&mut tx, &who, company_id, &[UsersManage]).await?;
    let now = fetch_now(&mut tx).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    let email = request
        .email
        .as_deref()
        .and_then(normalize_email)
        .ok_or_else(|| validation_error(&["email"]))?;
    let fields = normalize_create_member_fields(
        request.full_name,
        request.position,
        request.expires_at,
        request.tenant_permissions,
        today,
    )?;
    for permission in &fields.tenant_permissions {
        if !access.has_tenant_permission(permission) {
            return Err(privilege_escalation());
        }
    }
    let hash_value = json!({
        "email": email,
        "full_name": fields.full_name,
        "position": fields.position,
        "expires_at": fields.expires_at,
        "tenant_permissions": fields.tenant_permissions,
    });
    let hash = request_hash(CREATE_ENDPOINT, &company_id.to_string(), &hash_value)?;
    let scope = company_id.to_string();
    let idempotency = IdempotencyKey::new(who.sub, &scope, CREATE_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }
    let (target_id, created_new) = attach_or_create_account(&mut tx, &email).await?;
    let existing: Option<Uuid> = sqlx::query_scalar(queries::MEMBERSHIP_EXISTS_LOCK)
        .bind(target_id)
        .bind(company_id)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_some() {
        return Err(Error::new(409, "ALREADY_IN_COMPANY"));
    }
    employee_limit(
        &mut tx,
        &company,
        today,
        MembershipActivity::Inactive,
        MembershipActivity::Active,
    )
    .await?;
    sqlx::query(queries::MEMBERSHIP_INSERT)
        .bind(target_id)
        .bind(company_id)
        .bind(fields.tenant_permissions.clone())
        .bind(&fields.full_name)
        .bind(fields.position.as_deref())
        .bind(fields.expires_at)
        .execute(&mut *tx)
        .await?;
    if created_new {
        enqueue_credentials(&mut tx, target_id, &email, ACCOUNT_CREATED_EVENT).await?;
    }
    let member = company_member_response(&mut tx, target_id, company_id, &company, now).await?;
    let outcome = if created_new {
        "CREATED_NEW"
    } else {
        "ATTACHED_EXISTING"
    };
    let response_body = json!({"outcome": outcome, "member": member});
    let mut changes = BTreeMap::new();
    changes.insert("full_name".to_owned(), fields.full_name.clone());
    if let Some(position) = &fields.position {
        changes.insert("position".to_owned(), position.clone());
    }
    changes.insert(
        "expires_at".to_owned(),
        fields
            .expires_at
            .map_or_else(|| "null".to_owned(), |date| date.to_string()),
    );
    changes.insert(
        "tenant_permissions".to_owned(),
        fields.tenant_permissions.join(","),
    );
    changes.insert("outcome".to_owned(), outcome.to_owned());
    record_user_event(
        &mut tx,
        UserEvent {
            action: "MEMBERSHIP_CREATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: Some(CompanySnapshot {
                id: company.id,
                name: &company.name,
            }),
            target_user_id: target_id,
            target_email: Some(&email),
            target_name: Some(&fields.full_name),
            summary: "Создано членство пользователя в компании",
            changed_fields: &changes,
        },
    )
    .await?;
    store_idempotency(&mut tx, &idempotency, &hash, 201, Some(&response_body)).await?;
    tx.commit().await?;
    Ok(Outcome::Reply {
        code: 201,
        value: response_body,
        replayed: ReplayStatus::Original,
    })
}

async fn update_membership_inner(
    conn: &mut sqlx::PgConnection,
    update: MembershipUpdate<'_>,
    scope: MembershipScope<'_>,
) -> Result<Value> {
    let MembershipUpdate {
        target,
        request,
        today,
        now,
    } = update;
    let MembershipTarget {
        actor_id,
        actor_email,
        company,
        target_id,
    } = target;
    let membership = load_membership_for_update(conn, target_id, company.id).await?;
    let user = load_user_by_id(conn, target_id).await?;
    let old_role_perms = role_permissions(conn, company.id, membership.role.as_deref()).await?;
    let before_direct = direct_permissions(&membership.permissions, &old_role_perms);
    if scope.protects_self()
        && actor_id == target_id
        && (request.tenant_permissions.is_some()
            || request.expires_at.is_some()
            || request.clear_expires_at == Some(true))
    {
        return Err(self_modification_forbidden());
    }
    let mut invalid = Vec::new();
    let full_name = match request.full_name {
        None => membership.full_name.clone(),
        Some(raw) => match text_field(Some(raw), 200, "full_name", &mut invalid) {
            Some(value) => value,
            None => membership.full_name.clone(),
        },
    };
    let position = match request.position {
        None => membership.position.clone(),
        Some(raw) => normalized_position(Some(raw), &mut invalid),
    };
    let clear = request.clear_expires_at.unwrap_or(false);
    if clear && request.expires_at.is_some() {
        invalid.push("expires_at");
    }
    let expires_at = if clear {
        None
    } else if let Some(raw) = request.expires_at {
        match parse_expires_at(&raw) {
            Some(date) => {
                if Some(date) != membership.expires_at && date < today {
                    invalid.push("expires_at");
                }
                Some(date)
            }
            None => {
                invalid.push("expires_at");
                membership.expires_at
            }
        }
    } else {
        membership.expires_at
    };
    let permissions_requested = request.tenant_permissions.is_some();
    let (after_direct, role_final) = match request.tenant_permissions {
        Some(values) => match normalize_tenant_permissions(&values) {
            Some(permissions) => (permissions, None),
            None => {
                invalid.push("tenant_permissions");
                (before_direct.clone(), membership.role.clone())
            }
        },
        None => (before_direct.clone(), membership.role.clone()),
    };
    if !invalid.is_empty() {
        return Err(validation_error(&invalid));
    }
    if permissions_requested {
        for permission in &after_direct {
            if !before_direct.contains(permission) && !scope.allows_new_permission(permission) {
                return Err(privilege_escalation());
            }
        }
    }
    let before_admin = is_admin(
        &before_direct,
        &membership.manual_state,
        membership.expires_at,
        &user,
    );
    let after_admin = is_admin(&after_direct, &membership.manual_state, expires_at, &user);
    protect_last_admin(conn, company.id, target_id, before_admin, after_admin).await?;
    let old_activity = membership_activity(&membership.manual_state, membership.expires_at, today);
    let new_activity = membership_activity(&membership.manual_state, expires_at, today);
    employee_limit(conn, company, today, old_activity, new_activity).await?;
    sqlx::query(queries::MEMBERSHIP_UPDATE)
        .bind(target_id)
        .bind(company.id)
        .bind(&full_name)
        .bind(position.as_deref())
        .bind(expires_at)
        .bind(after_direct.clone())
        .bind(role_final.as_deref())
        .execute(&mut *conn)
        .await?;
    let mut changes = BTreeMap::new();
    if membership.full_name != full_name {
        changes.insert("full_name".to_owned(), full_name.clone());
    }
    if membership.position != position {
        changes.insert(
            "position".to_owned(),
            position.clone().unwrap_or_else(|| "null".to_owned()),
        );
    }
    if membership.expires_at != expires_at {
        changes.insert(
            "expires_at".to_owned(),
            expires_at.map_or_else(|| "null".to_owned(), |date| date.to_string()),
        );
    }
    if before_direct != after_direct {
        changes.insert("tenant_permissions".to_owned(), after_direct.join(","));
    }
    record_user_event(
        conn,
        UserEvent {
            action: "MEMBERSHIP_UPDATED",
            actor_id,
            actor_email,
            company: Some(CompanySnapshot {
                id: company.id,
                name: &company.name,
            }),
            target_user_id: target_id,
            target_email: Some(&user.email),
            target_name: Some(&full_name),
            summary: "Изменено членство пользователя в компании",
            changed_fields: &changes,
        },
    )
    .await?;
    if scope.is_vendor() {
        global_membership_response(conn, target_id, company, now).await
    } else {
        company_member_response(conn, target_id, company.id, company, now).await
    }
}

pub(crate) async fn company_update_member(
    app: App,
    (company_path, user_path): (String, String),
    context: RequestContext,
    body: Result<UpdateCompanyMemberRequest>,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    let request = body?;
    let company = lock_company(&mut tx, company_id).await?;
    let access = company_access(&mut tx, &who, company_id, &[UsersManage]).await?;
    let now = fetch_now(&mut tx).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    let response = update_membership_inner(
        &mut tx,
        MembershipUpdate {
            target: MembershipTarget {
                actor_id: who.sub,
                actor_email: &account.email,
                company: &company,
                target_id: user_id,
            },
            request,
            today,
            now,
        },
        MembershipScope::Company {
            access: Some(&access),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response))
}

pub(crate) async fn company_transfer_member(
    app: App,
    (company_path, user_path): (String, String),
    context: RequestContext,
    body: Result<TransferMembershipRequest>,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    let key = idempotency_key(&context)?;
    let request = body?;
    if who.sub == user_id {
        return Err(self_modification_forbidden());
    }
    let company = lock_company(&mut tx, company_id).await?;
    let _access = company_access(&mut tx, &who, company_id, &[UsersManage]).await?;
    let now = fetch_now(&mut tx).await?;
    let fields = normalize_transfer(request.target_email)?;
    let hash_value = json!({"target_email": fields.target_email});
    let target_context = format!("{company_id}:{user_id}");
    let hash = request_hash(TRANSFER_ENDPOINT, &target_context, &hash_value)?;
    let scope = company_id.to_string();
    let idempotency = IdempotencyKey::new(who.sub, &scope, TRANSFER_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }
    let source_membership = load_membership_for_update(&mut tx, user_id, company_id).await?;
    let source_account = load_user_by_id(&mut tx, user_id).await?;
    if fields.target_email == source_account.email {
        return Err(validation_error(&["target_email"]));
    }
    if source_membership.manual_state == "SUSPENDED" {
        return Err(state_conflict());
    }
    let (target_id, created_new) = attach_or_create_account(&mut tx, &fields.target_email).await?;
    let existing: Option<Uuid> = sqlx::query_scalar(queries::MEMBERSHIP_EXISTS_LOCK)
        .bind(target_id)
        .bind(company_id)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_some() {
        return Err(Error::new(409, "ALREADY_IN_COMPANY"));
    }
    sqlx::query(queries::MEMBERSHIP_TRANSFER)
        .bind(user_id)
        .bind(company_id)
        .bind(target_id)
        .execute(&mut *tx)
        .await?;
    if created_new {
        enqueue_credentials(
            &mut tx,
            target_id,
            &fields.target_email,
            ACCOUNT_CREATED_EVENT,
        )
        .await?;
    }
    let member = company_member_response(&mut tx, target_id, company_id, &company, now).await?;
    let mut changes = BTreeMap::new();
    changes.insert("email".to_owned(), fields.target_email.clone());
    changes.insert("previous_email".to_owned(), source_account.email.clone());
    changes.insert(
        "expires_at".to_owned(),
        source_membership
            .expires_at
            .map_or_else(|| "null".to_owned(), |date| date.to_string()),
    );
    changes.insert(
        "manual_state".to_owned(),
        source_membership.manual_state.clone(),
    );
    record_user_event(
        &mut tx,
        UserEvent {
            action: "MEMBERSHIP_TRANSFERRED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: Some(CompanySnapshot {
                id: company.id,
                name: &company.name,
            }),
            target_user_id: target_id,
            target_email: Some(&fields.target_email),
            target_name: Some(&source_membership.full_name),
            summary: "Членство пользователя перенесено на новый email",
            changed_fields: &changes,
        },
    )
    .await?;
    store_idempotency(&mut tx, &idempotency, &hash, 200, Some(&member)).await?;
    tx.commit().await?;
    Ok(Outcome::Reply {
        code: 200,
        value: member,
        replayed: ReplayStatus::Original,
    })
}

async fn suspend_membership_inner(
    conn: &mut sqlx::PgConnection,
    target: MembershipTarget<'_>,
    now: DateTime<Utc>,
    scope: MembershipScope<'_>,
) -> Result<Value> {
    let MembershipTarget {
        actor_id,
        actor_email,
        company,
        target_id,
    } = target;
    if scope.protects_self() && actor_id == target_id {
        return Err(self_modification_forbidden());
    }
    let membership = load_membership_for_update(conn, target_id, company.id).await?;
    let user = load_user_by_id(conn, target_id).await?;
    if membership.manual_state != "SUSPENDED" {
        let role_perms = role_permissions(conn, company.id, membership.role.as_deref()).await?;
        let direct = direct_permissions(&membership.permissions, &role_perms);
        let before_admin = is_admin(
            &direct,
            &membership.manual_state,
            membership.expires_at,
            &user,
        );
        protect_last_admin(
            conn,
            company.id,
            target_id,
            before_admin,
            AdminStatus::Member,
        )
        .await?;
        sqlx::query(queries::MEMBERSHIP_UPDATE_STATE)
            .bind(target_id)
            .bind(company.id)
            .bind("SUSPENDED")
            .execute(&mut *conn)
            .await?;
        let mut changes = BTreeMap::new();
        changes.insert("manual_state".to_owned(), "SUSPENDED".to_owned());
        record_user_event(
            conn,
            UserEvent {
                action: "MEMBERSHIP_SUSPENDED",
                actor_id,
                actor_email,
                company: Some(CompanySnapshot {
                    id: company.id,
                    name: &company.name,
                }),
                target_user_id: target_id,
                target_email: Some(&user.email),
                target_name: Some(&membership.full_name),
                summary: "Членство пользователя приостановлено",
                changed_fields: &changes,
            },
        )
        .await?;
    }
    if scope.is_vendor() {
        global_membership_response(conn, target_id, company, now).await
    } else {
        company_member_response(conn, target_id, company.id, company, now).await
    }
}

pub(crate) async fn company_suspend_member(
    app: App,
    (company_path, user_path): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    let company = lock_company(&mut tx, company_id).await?;
    let _access = company_access(&mut tx, &who, company_id, &[UsersManage]).await?;
    let now = fetch_now(&mut tx).await?;
    let response = suspend_membership_inner(
        &mut tx,
        MembershipTarget {
            actor_id: who.sub,
            actor_email: &account.email,
            company: &company,
            target_id: user_id,
        },
        now,
        MembershipScope::Company { access: None },
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response))
}

async fn resume_membership_inner(
    conn: &mut sqlx::PgConnection,
    target: MembershipTarget<'_>,
    now: DateTime<Utc>,
    scope: MembershipScope<'_>,
) -> Result<Value> {
    let MembershipTarget {
        actor_id,
        actor_email,
        company,
        target_id,
    } = target;
    let membership = load_membership_for_update(conn, target_id, company.id).await?;
    let user = load_user_by_id(conn, target_id).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    if membership.manual_state != "ACTIVE" {
        let new_activity = membership_activity("ACTIVE", membership.expires_at, today);
        employee_limit(
            conn,
            company,
            today,
            MembershipActivity::Inactive,
            new_activity,
        )
        .await?;
        sqlx::query(queries::MEMBERSHIP_UPDATE_STATE)
            .bind(target_id)
            .bind(company.id)
            .bind("ACTIVE")
            .execute(&mut *conn)
            .await?;
        let mut changes = BTreeMap::new();
        changes.insert("manual_state".to_owned(), "ACTIVE".to_owned());
        record_user_event(
            conn,
            UserEvent {
                action: "MEMBERSHIP_RESUMED",
                actor_id,
                actor_email,
                company: Some(CompanySnapshot {
                    id: company.id,
                    name: &company.name,
                }),
                target_user_id: target_id,
                target_email: Some(&user.email),
                target_name: Some(&membership.full_name),
                summary: "Членство пользователя возобновлено",
                changed_fields: &changes,
            },
        )
        .await?;
    }
    if scope.is_vendor() {
        global_membership_response(conn, target_id, company, now).await
    } else {
        company_member_response(conn, target_id, company.id, company, now).await
    }
}

pub(crate) async fn company_resume_member(
    app: App,
    (company_path, user_path): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    let company = lock_company(&mut tx, company_id).await?;
    let _access = company_access(&mut tx, &who, company_id, &[UsersManage]).await?;
    let now = fetch_now(&mut tx).await?;
    let response = resume_membership_inner(
        &mut tx,
        MembershipTarget {
            actor_id: who.sub,
            actor_email: &account.email,
            company: &company,
            target_id: user_id,
        },
        now,
        MembershipScope::Company { access: None },
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response))
}

async fn delete_membership_inner(
    conn: &mut sqlx::PgConnection,
    target: MembershipTarget<'_>,
    scope: MembershipScope<'_>,
) -> Result<Outcome> {
    let MembershipTarget {
        actor_id,
        actor_email,
        company,
        target_id,
    } = target;
    if scope.protects_self() && actor_id == target_id {
        return Err(self_modification_forbidden());
    }
    let membership = load_membership_for_update(conn, target_id, company.id).await?;
    let user = load_user_by_id(conn, target_id).await?;
    let role_perms = role_permissions(conn, company.id, membership.role.as_deref()).await?;
    let direct = direct_permissions(&membership.permissions, &role_perms);
    let before_admin = is_admin(
        &direct,
        &membership.manual_state,
        membership.expires_at,
        &user,
    );
    protect_last_admin(
        conn,
        company.id,
        target_id,
        before_admin,
        AdminStatus::Member,
    )
    .await?;
    sqlx::query(queries::MEMBERSHIP_DELETE)
        .bind(target_id)
        .bind(company.id)
        .execute(&mut *conn)
        .await?;
    let mut changes = BTreeMap::new();
    changes.insert("email".to_owned(), user.email.clone());
    changes.insert("full_name".to_owned(), membership.full_name.clone());
    record_user_event(
        conn,
        UserEvent {
            action: "MEMBERSHIP_DELETED",
            actor_id,
            actor_email,
            company: Some(CompanySnapshot {
                id: company.id,
                name: &company.name,
            }),
            target_user_id: target_id,
            target_email: Some(&user.email),
            target_name: Some(&membership.full_name),
            summary: "Членство пользователя удалено из компании",
            changed_fields: &changes,
        },
    )
    .await?;
    Ok(Outcome::Empty {
        code: 204,
        replayed: ReplayStatus::Original,
    })
}

pub(crate) async fn company_delete_member(
    app: App,
    (company_path, user_path): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let company_id = parse_company_path(&company_path)?;
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    let company = lock_company(&mut tx, company_id).await?;
    let _access = company_access(&mut tx, &who, company_id, &[UsersManage]).await?;
    let result = delete_membership_inner(
        &mut tx,
        MembershipTarget {
            actor_id: who.sub,
            actor_email: &account.email,
            company: &company,
            target_id: user_id,
        },
        MembershipScope::Company { access: None },
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn vendor_create_membership(
    app: App,
    user_path: String,
    context: RequestContext,
    body: Result<CreateGlobalMembershipRequest>,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let key = idempotency_key(&context)?;
    let request = body?;
    let company_id = match request.company_id.as_deref() {
        Some(raw) => parse_company_id(raw)?,
        None => return Err(validation_error(&["company_id"])),
    };
    let company = lock_company(&mut tx, company_id).await?;
    let now = fetch_now(&mut tx).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    let target = load_user_by_id_for_update(&mut tx, user_id).await?;
    if target.frozen {
        return Err(account_frozen_target(&target));
    }
    let fields = normalize_create_member_fields(
        request.full_name,
        request.position,
        request.expires_at,
        request.tenant_permissions,
        today,
    )?;
    let hash_value = json!({
        "company_id": company_id,
        "full_name": fields.full_name,
        "position": fields.position,
        "expires_at": fields.expires_at,
        "tenant_permissions": fields.tenant_permissions,
    });
    let target_key = format!("{user_id}:{company_id}");
    let hash = request_hash(VENDOR_CREATE_ENDPOINT, &target_key, &hash_value)?;
    let idempotency = IdempotencyKey::new(who.sub, "global", VENDOR_CREATE_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }
    let existing = sqlx::query_as::<_, MembershipRow>(queries::MEMBERSHIP_SELECT_FOR_UPDATE)
        .bind(user_id)
        .bind(company_id)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_some() {
        return Err(Error::new(409, "ALREADY_IN_COMPANY"));
    }
    employee_limit(
        &mut tx,
        &company,
        today,
        MembershipActivity::Inactive,
        MembershipActivity::Active,
    )
    .await?;
    sqlx::query(queries::MEMBERSHIP_INSERT)
        .bind(user_id)
        .bind(company_id)
        .bind(fields.tenant_permissions.clone())
        .bind(&fields.full_name)
        .bind(fields.position.as_deref())
        .bind(fields.expires_at)
        .execute(&mut *tx)
        .await?;
    let response_body = global_membership_response(&mut tx, user_id, &company, now).await?;
    let mut changes = BTreeMap::new();
    changes.insert("company_id".to_owned(), company_id.to_string());
    changes.insert("full_name".to_owned(), fields.full_name.clone());
    changes.insert(
        "expires_at".to_owned(),
        fields
            .expires_at
            .map_or_else(|| "null".to_owned(), |date| date.to_string()),
    );
    changes.insert(
        "tenant_permissions".to_owned(),
        fields.tenant_permissions.join(","),
    );
    record_user_event(
        &mut tx,
        UserEvent {
            action: "MEMBERSHIP_CREATED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: Some(CompanySnapshot {
                id: company.id,
                name: &company.name,
            }),
            target_user_id: user_id,
            target_email: Some(&target.email),
            target_name: Some(&fields.full_name),
            summary: "Создано членство пользователя в компании",
            changed_fields: &changes,
        },
    )
    .await?;
    store_idempotency(&mut tx, &idempotency, &hash, 201, Some(&response_body)).await?;
    tx.commit().await?;
    Ok(Outcome::Reply {
        code: 201,
        value: response_body,
        replayed: ReplayStatus::Original,
    })
}

pub(crate) async fn vendor_update_membership(
    app: App,
    (user_path, company_path): (String, String),
    context: RequestContext,
    body: Result<UpdateCompanyMemberRequest>,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let request = body?;
    let company = lock_company(&mut tx, company_id).await?;
    let now = fetch_now(&mut tx).await?;
    let today = local_today(timezone_or_utc(&company.business_timezone), now);
    let response = update_membership_inner(
        &mut tx,
        MembershipUpdate {
            target: MembershipTarget {
                actor_id: who.sub,
                actor_email: &account.email,
                company: &company,
                target_id: user_id,
            },
            request,
            today,
            now,
        },
        MembershipScope::Vendor,
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response))
}

pub(crate) async fn vendor_transfer_membership(
    app: App,
    (user_path, company_path): (String, String),
    context: RequestContext,
    body: Result<TransferMembershipRequest>,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let key = idempotency_key(&context)?;
    let request = body?;
    let company = lock_company(&mut tx, company_id).await?;
    let now = fetch_now(&mut tx).await?;
    let fields = normalize_transfer(request.target_email)?;
    let hash_value = json!({"target_email": fields.target_email});
    let target_key = format!("{user_id}:{company_id}");
    let hash = request_hash(VENDOR_TRANSFER_ENDPOINT, &target_key, &hash_value)?;
    let idempotency = IdempotencyKey::new(who.sub, "global", VENDOR_TRANSFER_ENDPOINT, &key);
    lock_idempotency(&mut tx, &idempotency).await?;
    if let Some((code, saved)) = find_saved_idempotency(&mut tx, &idempotency, &hash).await? {
        tx.commit().await?;
        return Ok(saved_outcome(code, saved, ReplayStatus::Replayed));
    }
    let source_membership = load_membership_for_update(&mut tx, user_id, company_id).await?;
    let source_account = load_user_by_id(&mut tx, user_id).await?;
    if fields.target_email == source_account.email {
        return Err(validation_error(&["target_email"]));
    }
    if source_membership.manual_state == "SUSPENDED" {
        return Err(state_conflict());
    }
    let (target_id, created_new) = attach_or_create_account(&mut tx, &fields.target_email).await?;
    let existing = sqlx::query_as::<_, MembershipRow>(queries::MEMBERSHIP_SELECT_FOR_UPDATE)
        .bind(target_id)
        .bind(company_id)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_some() {
        return Err(Error::new(409, "ALREADY_IN_COMPANY"));
    }
    sqlx::query(queries::MEMBERSHIP_TRANSFER)
        .bind(user_id)
        .bind(company_id)
        .bind(target_id)
        .execute(&mut *tx)
        .await?;
    if created_new {
        enqueue_credentials(
            &mut tx,
            target_id,
            &fields.target_email,
            ACCOUNT_CREATED_EVENT,
        )
        .await?;
    }
    let response_body = global_membership_response(&mut tx, target_id, &company, now).await?;
    let mut changes = BTreeMap::new();
    changes.insert("email".to_owned(), fields.target_email.clone());
    changes.insert("previous_email".to_owned(), source_account.email.clone());
    record_user_event(
        &mut tx,
        UserEvent {
            action: "MEMBERSHIP_TRANSFERRED",
            actor_id: who.sub,
            actor_email: &account.email,
            company: Some(CompanySnapshot {
                id: company.id,
                name: &company.name,
            }),
            target_user_id: target_id,
            target_email: Some(&fields.target_email),
            target_name: Some(&source_membership.full_name),
            summary: "Членство пользователя перенесено на новый email",
            changed_fields: &changes,
        },
    )
    .await?;
    store_idempotency(&mut tx, &idempotency, &hash, 200, Some(&response_body)).await?;
    tx.commit().await?;
    Ok(Outcome::Reply {
        code: 200,
        value: response_body,
        replayed: ReplayStatus::Original,
    })
}

pub(crate) async fn vendor_suspend_membership(
    app: App,
    (user_path, company_path): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let company = lock_company(&mut tx, company_id).await?;
    let now = fetch_now(&mut tx).await?;
    let response = suspend_membership_inner(
        &mut tx,
        MembershipTarget {
            actor_id: who.sub,
            actor_email: &account.email,
            company: &company,
            target_id: user_id,
        },
        now,
        MembershipScope::Vendor,
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response))
}

pub(crate) async fn vendor_resume_membership(
    app: App,
    (user_path, company_path): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let company = lock_company(&mut tx, company_id).await?;
    let now = fetch_now(&mut tx).await?;
    let response = resume_membership_inner(
        &mut tx,
        MembershipTarget {
            actor_id: who.sub,
            actor_email: &account.email,
            company: &company,
            target_id: user_id,
        },
        now,
        MembershipScope::Vendor,
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Json(response))
}

pub(crate) async fn vendor_delete_membership(
    app: App,
    (user_path, company_path): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let user_id = parse_user_path(&user_path)?;
    let company_id = parse_company_path(&company_path)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    let account = authenticated_account(&mut tx, &who).await?;
    require_global_admin(&account)?;
    let company = lock_company(&mut tx, company_id).await?;
    let result = delete_membership_inner(
        &mut tx,
        MembershipTarget {
            actor_id: who.sub,
            actor_email: &account.email,
            company: &company,
            target_id: user_id,
        },
        MembershipScope::Vendor,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}
