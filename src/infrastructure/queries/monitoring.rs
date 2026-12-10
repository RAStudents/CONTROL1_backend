pub(crate) const MONITORING_SELECT_DEVICE: &str = r#"
SELECT 1
FROM devices
WHERE company_id = $1 AND id = $2
"#;
pub(crate) const MONITORING_SELECT_NOW: &str = "SELECT clock_timestamp()";
pub(crate) const MONITORING_SELECT_TELEMETRY: &str = r#"
SELECT
    captured_at,
    health,
    performance
FROM telemetry
WHERE
    company_id = $1
    AND device_id = $2
    AND captured_at >= $3
    AND captured_at <= $4
ORDER BY captured_at DESC, id DESC
LIMIT $5
"#;
pub(crate) const MONITORING_SELECT_EVENTS: &str = r#"
SELECT
    id,
    coalesce(event_code, event_type_id) AS code,
    occurred_at,
    device_snapshot,
    performance
FROM events
WHERE
    company_id = $1
    AND device_id = $2
    AND occurred_at >= $3
    AND occurred_at <= $4
ORDER BY occurred_at DESC, id ASC
LIMIT $5
"#;
pub(crate) const MONITORING_SELECT_THRESHOLDS: &str = r#"
SELECT
    metric_path,
    warning_at,
    critical_at
FROM device_thresholds
WHERE company_id = $1 AND device_id = $2
ORDER BY metric_path
"#;
pub(crate) const RESTRICTION_SELECT_COMPANIES: &str = r#"
SELECT
    restriction,
    restriction_details
FROM companies
WHERE id = $1
"#;
