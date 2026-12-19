pub(crate) const SET_TRANSACTION_REPEATABLE_READ: &str =
    "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ";

pub(crate) const SELECT_ALL_COMPANIES: &str = r#"
SELECT
    id,
    name,
    business_timezone
FROM companies
ORDER BY name, id
"#;

pub(crate) const SELECT_COMPANIES_BY_IDS: &str = r#"
SELECT
    id,
    name,
    business_timezone
FROM companies
WHERE id = ANY($1::uuid[])
ORDER BY name, id
"#;

pub(crate) const SELECT_EVENT_TYPES: &str = r#"
SELECT
    company_id,
    id,
    name
FROM event_types
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_LOCATIONS: &str = r#"
SELECT
    company_id,
    id,
    name
FROM locations
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_DEVICES: &str = r#"
SELECT
    company_id,
    id,
    name,
    location_id
FROM devices
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_HISTORICAL_EVENT_TYPES: &str = r#"
SELECT DISTINCT
    company_id,
    event_type_id
FROM events
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_HISTORICAL_LOCATIONS: &str = r#"
SELECT DISTINCT
    company_id,
    location_id
FROM events
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_HISTORICAL_DEVICES: &str = r#"
SELECT DISTINCT
    company_id,
    device_id,
    location_id
FROM events
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_TYPE_MAPPINGS: &str = r#"
SELECT
    m.company_id,
    m.event_type_id,
    m.canonical_id,
    g.label
FROM statistics_type_mappings AS m
INNER JOIN statistics_type_groups AS g ON g.canonical_id = m.canonical_id
WHERE m.company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_SOURCE_STATUS: &str = r#"
SELECT
    company_id,
    available
FROM statistics_source_status
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_OBSERVATION_DAYS: &str = r#"
SELECT
    company_id,
    local_date,
    location_id,
    device_id,
    coverage
FROM statistics_observation_days
WHERE
    company_id = ANY($1::uuid[])
    AND local_date >= $2
    AND local_date <= $3
"#;

pub(crate) const SELECT_OBSERVATION_VOLUMES: &str = r#"
SELECT
    company_id,
    local_date,
    location_id,
    device_id,
    direction,
    volume::float8 AS volume,
    unit
FROM statistics_observation_volumes
WHERE
    company_id = ANY($1::uuid[])
    AND local_date >= $2
    AND local_date <= $3
"#;

pub(crate) const SELECT_OBSERVATION_HOURS: &str = r#"
SELECT
    company_id,
    local_date,
    hour,
    occurrence,
    location_id,
    device_id
FROM statistics_observation_hours
WHERE
    company_id = ANY($1::uuid[])
    AND local_date >= $2
    AND local_date <= $3
"#;

pub(crate) const SELECT_EVENT_WEIGHTS: &str = r#"
SELECT
    company_id,
    event_type_id,
    category_code,
    direction,
    coefficient::float8 AS coefficient,
    valid_from,
    valid_to
FROM statistics_event_weights
WHERE company_id = ANY($1::uuid[])
"#;

pub(crate) const SELECT_SELECTION_EVENTS: &str = r#"
SELECT
    e.id,
    e.event_type_id,
    e.category_code,
    e.location_id,
    e.device_id,
    e.occurred_at,
    v.status,
    v.is_erroneous
FROM events AS e
INNER JOIN event_versions AS v
    ON
        (v.company_id, v.event_id) = (e.company_id, e.id)
        AND v.valid_to_sequence IS NULL
WHERE
    e.company_id = $1
    AND e.occurred_at >= $2
    AND e.occurred_at < $3
    AND (
        (cardinality($4::text[]) = 0 AND cardinality($5::text[]) = 0)
        OR (cardinality($4::text[]) > 0 AND e.location_id = ANY($4::text[]))
        OR (cardinality($5::text[]) > 0 AND e.device_id = ANY($5::text[]))
    )
    AND (cardinality($6::text[]) = 0 OR e.event_type_id = ANY($6::text[]))
ORDER BY e.occurred_at DESC, e.id DESC
"#;

pub(crate) const INSERT_SNAPSHOT: &str = r#"
INSERT INTO statistics_snapshots (
    snapshot_id,
    user_id,
    query_json,
    response_json,
    metadata_json,
    expires_at
)
VALUES ($1, $2, $3, $4, $5, clock_timestamp() + interval '30 minutes')
"#;

pub(crate) const INSERT_SNAPSHOT_ROW: &str = r#"
INSERT INTO statistics_snapshot_rows (
    snapshot_id,
    side,
    row_id,
    group_kind,
    type_ref,
    place_ref,
    title,
    note,
    count,
    codes
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
"#;

pub(crate) const INSERT_SNAPSHOT_EVENT: &str = r#"
INSERT INTO statistics_snapshot_events (
    snapshot_id,
    side,
    company_id,
    event_id,
    occurred_at,
    local_date,
    local_hour,
    local_occurrence,
    event_type_id,
    event_type_name,
    category_code,
    location_id,
    location_name,
    device_id,
    device_name,
    type_option_id,
    place_option_id,
    status,
    is_erroneous
)
SELECT
    $1,
    $2,
    e.company_id,
    e.event_id,
    e.occurred_at,
    e.local_date,
    e.local_hour,
    e.local_occurrence,
    e.event_type_id,
    e.event_type_name,
    e.category_code,
    e.location_id,
    e.location_name,
    e.device_id,
    e.device_name,
    e.type_option_id,
    e.place_option_id,
    e.status,
    e.is_erroneous
FROM jsonb_to_recordset($3) AS e (
    company_id uuid,
    event_id text,
    occurred_at timestamptz,
    local_date date,
    local_hour smallint,
    local_occurrence smallint,
    event_type_id text,
    event_type_name text,
    category_code text,
    location_id text,
    location_name text,
    device_id text,
    device_name text,
    type_option_id text,
    place_option_id text,
    status text,
    is_erroneous boolean
)
"#;

pub(crate) const SELECT_SNAPSHOT_HEADER: &str = r#"
SELECT
    user_id,
    query_json,
    response_json,
    metadata_json,
    expires_at <= clock_timestamp() AS expired
FROM statistics_snapshots
WHERE snapshot_id = $1
"#;

pub(crate) const SELECT_SNAPSHOT_ROW: &str = r#"
SELECT
    type_ref,
    place_ref,
    count
FROM statistics_snapshot_rows
WHERE snapshot_id = $1 AND side = $2 AND row_id = $3
"#;

pub(crate) const SELECT_DETAILS_BY_DAY: &str = r#"
SELECT
    local_date::text AS local_date,
    count(*)::int AS count
FROM statistics_snapshot_events
WHERE
    snapshot_id = $1
    AND side = $2
    AND NOT is_erroneous
    AND ($3::text IS NULL OR type_option_id = $3)
    AND ($4::text IS NULL OR place_option_id = $4)
GROUP BY local_date
ORDER BY local_date
"#;

pub(crate) const SELECT_DETAILS_BY_CAMERA: &str = r#"
SELECT
    company_id::text AS company_id,
    device_id,
    min(device_name) AS device_name,
    count(*)::int AS count
FROM statistics_snapshot_events
WHERE
    snapshot_id = $1
    AND side = $2
    AND NOT is_erroneous
    AND ($3::text IS NULL OR type_option_id = $3)
    AND ($4::text IS NULL OR place_option_id = $4)
GROUP BY company_id, device_id
ORDER BY count(*) DESC, min(device_name), company_id::text, device_id
"#;

pub(crate) const SELECT_DETAILS_EVENTS: &str = r#"
SELECT
    company_id::text AS company_id,
    event_id,
    occurred_at,
    device_name
FROM statistics_snapshot_events
WHERE
    snapshot_id = $1
    AND side = $2
    AND NOT is_erroneous
    AND ($3::text IS NULL OR type_option_id = $3)
    AND ($4::text IS NULL OR place_option_id = $4)
ORDER BY occurred_at DESC, event_id DESC, company_id::text
LIMIT $6 OFFSET $5
"#;

pub(crate) const SELECT_EXPORT_EVENTS: &str = r#"
SELECT
    side,
    company_id::text AS company_id,
    event_id,
    occurred_at,
    local_date::text AS local_date,
    local_hour,
    local_occurrence,
    event_type_id,
    event_type_name,
    category_code,
    location_id,
    location_name,
    device_id,
    device_name,
    type_option_id,
    place_option_id,
    status,
    is_erroneous
FROM statistics_snapshot_events
WHERE snapshot_id = $1
ORDER BY side, company_id::text, occurred_at DESC, event_id DESC
"#;

pub(crate) const DELETE_EXPIRED_SNAPSHOTS: &str = r#"
DELETE FROM statistics_snapshots
WHERE expires_at <= clock_timestamp()
"#;
