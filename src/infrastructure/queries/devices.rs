pub(crate) const SELECT_COMPANY_STREAM_COUNTERS_FOR_UPDATE: &str = r#"
SELECT last_sequence FROM company_stream_counters
WHERE company_id = $1 FOR UPDATE
"#;
pub(crate) const SET_AUDIT_ACTOR: &str = "SELECT set_config('control.audit_actor', $1, true)";
pub(crate) const OVERVIEW_SELECT_LOCATIONS: &str = r#"
SELECT
    id,
    name
FROM locations
WHERE company_id = $1
ORDER BY id
"#;
pub(crate) const OVERVIEW_SELECT_DEVICES: &str = r#"
SELECT
    id,
    location_id,
    coalesce(external_id, id) AS external_id,
    name,
    health
FROM devices
WHERE company_id = $1
ORDER BY id
"#;
pub(crate) const LOCATION_EXISTS: &str = r#"
SELECT 1
FROM locations
WHERE company_id = $1 AND id = $2
"#;
pub(crate) const LOCATION_SELECT_FOR_UPDATE: &str = r#"
SELECT 1
FROM locations
WHERE company_id = $1 AND id = $2 FOR UPDATE
"#;
pub(crate) const LOCATION_NAME_EXISTS: &str = r#"
SELECT 1
FROM locations
WHERE company_id = $1 AND lower(name) = lower($2)
LIMIT 1
"#;
pub(crate) const LOCATION_NAME_EXISTS_OTHER: &str = r#"
SELECT 1
FROM locations
WHERE company_id = $1 AND lower(name) = lower($2) AND id <> $3
LIMIT 1
"#;
pub(crate) const LOCATION_INSERT: &str = r#"
INSERT INTO locations (company_id, id, name)
VALUES ($1, $2, $3)
"#;
pub(crate) const LOCATION_UPDATE: &str = r#"
UPDATE locations SET name = $3
WHERE company_id = $1 AND id = $2
"#;
pub(crate) const LOCATION_HAS_DEVICES: &str = r#"
SELECT 1
FROM devices
WHERE company_id = $1 AND location_id = $2
LIMIT 1
"#;
pub(crate) const LOCATION_DELETE: &str = r#"
DELETE FROM locations
WHERE company_id = $1 AND id = $2
"#;
pub(crate) const DEVICE_EXTERNAL_ID_EXISTS: &str = r#"
SELECT 1
FROM devices
WHERE
    company_id = $1
    AND location_id = $2
    AND lower(coalesce(external_id, id)) = lower($3)
LIMIT 1
"#;
pub(crate) const DEVICE_EXTERNAL_ID_EXISTS_OTHER: &str = r#"
SELECT 1
FROM devices
WHERE
    company_id = $1
    AND location_id = $2
    AND lower(coalesce(external_id, id)) = lower($3)
    AND id <> $4
LIMIT 1
"#;
pub(crate) const DEVICE_INSERT: &str = r#"
INSERT INTO devices (company_id, id, name, location_id, health, external_id)
VALUES ($1, $2, $3, $4, 'UNKNOWN', $5)
"#;
pub(crate) const DEVICE_SELECT_FOR_UPDATE: &str = r#"
SELECT
    id,
    location_id,
    coalesce(external_id, id) AS external_id,
    name,
    health
FROM devices
WHERE company_id = $1 AND id = $2 FOR UPDATE
"#;
pub(crate) const DEVICE_UPDATE: &str = r#"
UPDATE devices
SET location_id = $3, external_id = $4, name = $5
WHERE company_id = $1 AND id = $2
"#;
pub(crate) const DEVICE_HAS_OPERATIONS: &str = r#"
SELECT 1
FROM device_operations
WHERE company_id = $1 AND device_id = $2
LIMIT 1
"#;
pub(crate) const DEVICE_DELETE: &str = r#"
DELETE FROM devices
WHERE company_id = $1 AND id = $2
"#;
