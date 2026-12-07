use crate::domain::access::{GLOBAL, TENANT};
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use serde_json::{Map, Value};

pub(crate) const DASHBOARD_PERMISSIONS: &[&str] = &[
    "COMPANIES_MONITOR",
    "COMPANIES_CREATE",
    "COMPANIES_UPDATE",
    "COMPANIES_FREEZE",
];
pub(crate) const GLOBAL_USERS_MANAGE: &str = "GLOBAL_USERS_MANAGE";
pub(crate) const COMPANIES_FREEZE: &str = "COMPANIES_FREEZE";
pub(crate) const SUPPORT_PERMISSIONS: &[&str] =
    &["DEVICE_DIAGNOSTICS", "DEVICE_RESTART", "TOKEN_ROTATE"];
pub(crate) const SUPPORT_MODES: &[&str] = &["READ_ONLY_SUPPORT", "ENGINEERING_SUPPORT"];
pub(crate) const COMPANY_RESTRICTION_TYPES: &[&str] = &[
    "BILLING_DEBT",
    "MAINTENANCE",
    "ADMIN_BLOCKED",
    "TERMS_VIOLATION",
    "SECURITY_COMPROMISE",
    "OTHER",
];
pub(crate) const ACCOUNT_RESTRICTION_TYPES: &[&str] = &[
    "ADMIN_BLOCKED",
    "TERMS_VIOLATION",
    "SECURITY_COMPROMISE",
    "OTHER",
];
pub(crate) const ACCOUNT_CREATED_EVENT: &str = "ACCOUNT_CREATED";
pub(crate) const CREDENTIALS_RESEND_EVENT: &str = "CREDENTIALS_RESEND";

pub(crate) fn has_dashboard_permission(permissions: &[String]) -> bool {
    permissions
        .iter()
        .any(|permission| DASHBOARD_PERMISSIONS.contains(&permission.as_str()))
}

pub(crate) fn has_permission(permissions: &[String], required: &str) -> bool {
    permissions.iter().any(|permission| permission == required)
}

pub(crate) fn has_global_permission(permissions: &[String], required: &str) -> bool {
    has_permission(permissions, required)
}

pub(crate) fn normalize_global_permissions(input: &[String]) -> Option<Vec<String>> {
    if input
        .iter()
        .any(|permission| !GLOBAL.contains(&permission.as_str()))
    {
        return None;
    }
    Some(
        GLOBAL
            .iter()
            .filter(|permission| input.iter().any(|value| value == *permission))
            .map(|permission| (*permission).to_owned())
            .collect(),
    )
}

pub(crate) fn normalize_cli_global_permissions(input: &[String]) -> Option<Vec<String>> {
    let mut expanded = Vec::new();
    for permission in input {
        if permission == "COMPANIES_MANAGE" {
            expanded.extend(
                ["COMPANIES_CREATE", "COMPANIES_UPDATE", "COMPANIES_FREEZE"]
                    .iter()
                    .map(|value| (*value).to_owned()),
            );
        } else {
            expanded.push(permission.clone());
        }
    }
    normalize_global_permissions(&expanded)
}

pub(crate) fn normalize_tenant_permissions(input: &[String]) -> Option<Vec<String>> {
    if input
        .iter()
        .any(|permission| !TENANT.contains(&permission.as_str()))
    {
        return None;
    }
    let has = |required: &str| input.iter().any(|permission| permission == required);
    if has("EVENTS_REVIEW") && !has("EVENTS_READ") {
        return None;
    }
    if (has("DEVICES_CREATE") || has("DEVICES_UPDATE") || has("DEVICES_DELETE"))
        && !has("DEVICES_READ")
    {
        return None;
    }
    if has("REPORTS_EXPORT") && (!has("REPORTS_READ") || !has("EVENTS_READ")) {
        return None;
    }
    if has("DICTIONARIES_MANAGE") && !has("DICTIONARIES_READ") {
        return None;
    }
    if has("USERS_MANAGE") && !has("USERS_READ") {
        return None;
    }
    Some(
        TENANT
            .iter()
            .filter(|permission| input.iter().any(|value| value == *permission))
            .map(|permission| (*permission).to_owned())
            .collect(),
    )
}

pub(crate) fn normalize_support_permissions(input: &[String]) -> Option<Vec<String>> {
    if input
        .iter()
        .any(|permission| !SUPPORT_PERMISSIONS.contains(&permission.as_str()))
    {
        return None;
    }
    Some(
        SUPPORT_PERMISSIONS
            .iter()
            .filter(|permission| input.iter().any(|value| value == *permission))
            .map(|permission| (*permission).to_owned())
            .collect(),
    )
}

pub(crate) fn normalize_support_mode(mode: &str) -> String {
    if SUPPORT_MODES.contains(&mode) {
        mode.to_owned()
    } else if mode == "SUPPORT" {
        "ENGINEERING_SUPPORT".to_owned()
    } else {
        "UNKNOWN".to_owned()
    }
}

pub(crate) fn support_permissions_with_fallback(stored: &[String]) -> Vec<String> {
    normalize_support_permissions(stored).unwrap_or_default()
}

pub(crate) fn effective_support_permissions(mode: &str, stored: &[String]) -> Vec<String> {
    let stored = support_permissions_with_fallback(stored);
    match normalize_support_mode(mode).as_str() {
        "READ_ONLY_SUPPORT" => stored
            .into_iter()
            .filter(|permission| permission == "DEVICE_DIAGNOSTICS")
            .collect(),
        "ENGINEERING_SUPPORT" => stored,
        _ => Vec::new(),
    }
}

pub(crate) fn normalize_email(raw: &str) -> Option<String> {
    let email = raw.trim().to_lowercase();
    if email.is_empty()
        || email.len() > 320
        || email.chars().any(|c| c.is_whitespace() || c.is_control())
        || email.matches('@').count() != 1
    {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    if local.is_empty() || local.len() > 64 || local.starts_with('.') || local.ends_with('.') {
        return None;
    }
    let mut labels = domain.split('.');
    if labels.clone().count() < 2
        || labels.any(|label| {
            label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-')
        })
    {
        return None;
    }
    Some(email)
}

pub(crate) fn parse_local_date(raw: &str) -> Option<NaiveDate> {
    if raw.len() != 10 {
        return None;
    }
    let date = NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?;
    (date.format("%Y-%m-%d").to_string() == raw).then_some(date)
}

pub(crate) fn parse_timezone(raw: &str) -> Option<Tz> {
    raw.parse::<Tz>().ok()
}

pub(crate) fn timezone_or_utc(raw: &str) -> Tz {
    raw.parse::<Tz>().unwrap_or(chrono_tz::UTC)
}

pub(crate) fn local_today(timezone: Tz, now: DateTime<Utc>) -> NaiveDate {
    now.with_timezone(&timezone).date_naive()
}

pub(crate) fn is_expired(expires_at: Option<NaiveDate>, today: NaiveDate) -> bool {
    expires_at.is_some_and(|date| date < today)
}

pub(crate) fn effective_company_restriction(
    manual: Option<&str>,
    expires_at: Option<NaiveDate>,
    today: NaiveDate,
) -> Option<&str> {
    manual.or_else(|| is_expired(expires_at, today).then_some("BILLING_DEBT"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MembershipExpiration {
    Active,
    Expired,
}

impl From<bool> for MembershipExpiration {
    fn from(expired: bool) -> Self {
        if expired { Self::Expired } else { Self::Active }
    }
}

pub(crate) fn effective_state(
    manual_state: &str,
    expired: impl Into<MembershipExpiration>,
) -> &'static str {
    if manual_state == "SUSPENDED" {
        "SUSPENDED"
    } else if matches!(expired.into(), MembershipExpiration::Expired) {
        "EXPIRED"
    } else {
        "ACTIVE"
    }
}

pub(crate) fn membership_is_active(
    manual_state: &str,
    expires_at: Option<NaiveDate>,
    today: NaiveDate,
) -> bool {
    manual_state == "ACTIVE" && !is_expired(expires_at, today)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccountFreeze {
    Active,
    Frozen,
}

impl From<bool> for AccountFreeze {
    fn from(frozen: bool) -> Self {
        if frozen { Self::Frozen } else { Self::Active }
    }
}

pub(crate) fn account_status(frozen: impl Into<AccountFreeze>) -> &'static str {
    if matches!(frozen.into(), AccountFreeze::Frozen) {
        "FROZEN"
    } else {
        "ACTIVE"
    }
}

pub(crate) fn company_status(restriction: Option<&str>) -> &'static str {
    if restriction.is_some() {
        "RESTRICTED"
    } else {
        "ACTIVE"
    }
}

pub(crate) fn support_grant_status(
    revoked_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> &'static str {
    if revoked_at.is_some() {
        "REVOKED"
    } else if expires_at.is_some_and(|expires| expires <= now) {
        "EXPIRED"
    } else {
        "ACTIVE"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrantActivity {
    Active,
    Inactive,
}

impl From<bool> for GrantActivity {
    fn from(active: bool) -> Self {
        if active { Self::Active } else { Self::Inactive }
    }
}

pub(crate) fn remaining_ttl_sec(
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    active: impl Into<GrantActivity>,
) -> Option<i64> {
    let active = matches!(active.into(), GrantActivity::Active);
    expires_at.map(|expires| {
        if active {
            (expires - now).num_seconds().max(0)
        } else {
            0
        }
    })
}

pub(crate) fn restriction_json(
    kind: &str,
    reason: Option<&str>,
    restricted_at: Option<DateTime<Utc>>,
    until_at: Option<DateTime<Utc>>,
    support_contact: Option<&str>,
) -> Value {
    let mut restriction = Map::new();
    restriction.insert("type".to_owned(), Value::String(kind.to_owned()));
    restriction.insert(
        "reason".to_owned(),
        reason.map_or(Value::Null, |value| Value::String(value.to_owned())),
    );
    restriction.insert(
        "restricted_at".to_owned(),
        restricted_at.map_or(Value::Null, |value| serde_json::json!(value)),
    );
    restriction.insert(
        "until_at".to_owned(),
        until_at.map_or(Value::Null, |value| serde_json::json!(value)),
    );
    restriction.insert(
        "support_contact".to_owned(),
        support_contact.map_or(Value::Null, |value| Value::String(value.to_owned())),
    );
    Value::Object(restriction)
}

pub(crate) fn company_restriction_json(
    kind: Option<&str>,
    details: Option<&Value>,
) -> Option<Value> {
    let kind = kind?;
    let details = details.and_then(Value::as_object);
    let text = |key: &str| details.and_then(|map| map.get(key)).and_then(Value::as_str);
    let mut value = restriction_json(
        kind,
        text("reason"),
        details
            .and_then(|map| map.get("restricted_at"))
            .and_then(|item| serde_json::from_value::<DateTime<Utc>>(item.clone()).ok()),
        details
            .and_then(|map| map.get("until_at"))
            .and_then(|item| serde_json::from_value::<DateTime<Utc>>(item.clone()).ok()),
        text("support_contact"),
    );
    if let Some(map) = value.as_object_mut() {
        for key in ["reason", "restricted_at", "until_at", "support_contact"] {
            if let Some(raw) = details.and_then(|source| source.get(key))
                && map.get(key).is_some_and(Value::is_null)
            {
                map.insert(key.to_owned(), raw.clone());
            }
        }
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_dependencies_and_canonical_order_are_enforced() {
        assert!(normalize_tenant_permissions(&["EVENTS_REVIEW".into()]).is_none());
        assert!(normalize_tenant_permissions(&["USERS_MANAGE".into()]).is_none());
        assert!(
            normalize_tenant_permissions(&[
                "EVENTS_READ".into(),
                "EVENTS_REVIEW".into(),
                "EVENTS_READ".into()
            ])
            .unwrap()
                == vec!["EVENTS_READ".to_owned(), "EVENTS_REVIEW".to_owned()]
        );
    }

    #[test]
    fn legacy_support_mode_and_unsupported_dates_are_handled() {
        assert_eq!(normalize_support_mode("SUPPORT"), "ENGINEERING_SUPPORT");
        assert_eq!(
            normalize_support_mode("READ_ONLY_SUPPORT"),
            "READ_ONLY_SUPPORT"
        );
        assert_eq!(normalize_support_mode("UNRECOGNIZED"), "UNKNOWN");
        assert!(parse_local_date("2026-12-31").is_some());
        assert!(parse_local_date("2026-2-1").is_none());
        assert!(normalize_email(" User@Example.Test ").is_some());
        assert!(normalize_email("bad").is_none());
    }

    #[test]
    fn support_permissions_fail_closed_without_valid_storage() {
        assert!(support_permissions_with_fallback(&[]).is_empty());
        assert!(support_permissions_with_fallback(&["UNKNOWN".into()]).is_empty());
        assert_eq!(
            support_permissions_with_fallback(&[
                "TOKEN_ROTATE".into(),
                "DEVICE_DIAGNOSTICS".into(),
            ]),
            vec!["DEVICE_DIAGNOSTICS".to_owned(), "TOKEN_ROTATE".to_owned()]
        );
    }

    #[test]
    fn support_mode_limits_effective_permissions() {
        let all = SUPPORT_PERMISSIONS
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            effective_support_permissions("READ_ONLY_SUPPORT", &all),
            vec!["DEVICE_DIAGNOSTICS".to_owned()]
        );
        assert_eq!(
            effective_support_permissions("ENGINEERING_SUPPORT", &all),
            all
        );
        assert_eq!(effective_support_permissions("SUPPORT", &all), all);
        assert!(effective_support_permissions("UNRECOGNIZED", &all).is_empty());
    }

    #[test]
    fn remaining_ttl_and_status_handle_indefinite_grants() {
        let now = DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let future = now + chrono::Duration::seconds(42);
        assert_eq!(remaining_ttl_sec(None, now, GrantActivity::Active), None);
        assert_eq!(
            remaining_ttl_sec(Some(future), now, GrantActivity::Active),
            Some(42)
        );
        assert_eq!(
            remaining_ttl_sec(Some(future), now, GrantActivity::Inactive),
            Some(0)
        );
        assert_eq!(
            remaining_ttl_sec(Some(now), now, GrantActivity::Active),
            Some(0)
        );
        assert_eq!(support_grant_status(None, None, now), "ACTIVE");
        assert_eq!(support_grant_status(None, Some(now), now), "EXPIRED");
        assert_eq!(
            support_grant_status(Some(now), Some(future), now),
            "REVOKED"
        );
    }

    #[test]
    fn company_expiry_adds_billing_restriction_without_hiding_manual() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
        let yesterday = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        assert_eq!(
            effective_company_restriction(None, Some(yesterday), today),
            Some("BILLING_DEBT")
        );
        assert_eq!(
            effective_company_restriction(None, Some(today), today),
            None
        );
        assert_eq!(
            effective_company_restriction(Some("MAINTENANCE"), Some(yesterday), today),
            Some("MAINTENANCE")
        );
    }
}
