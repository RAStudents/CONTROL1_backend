pub(crate) const SELECT_BOUNDARY: &str = r#"
SELECT COALESCE(
    (
        SELECT last_publication FROM company_audit_counters
        WHERE company_id = $1
    ),
    0
)
"#;

pub(crate) const SELECT_HAS_ANY: &str = r#"
SELECT EXISTS(
    SELECT 1
    FROM company_audit_events
    WHERE company_id = $1 AND publication_number <= $2
)
"#;

pub(crate) const LIST_EVENTS: &str = r#"
SELECT
    e.event_id,
    e.occurred_at,
    e.action_code,
    e.actor_type,
    e.actor_id,
    e.actor_name
FROM company_audit_events AS e
WHERE
    e.company_id = $1
    AND e.publication_number <= $2
    AND e.occurred_at >= $3
    AND e.occurred_at < $4
    AND (
        cardinality($5::text[]) = 0
        OR (e.actor_type = 'EMPLOYEE' AND e.actor_id = ANY($5))
        OR (e.target_type = 'EMPLOYEE' AND e.target_id = ANY($5))
    )
    AND (
        cardinality($6::text[]) = 0
        OR (e.actor_type = 'DEVICE' AND e.actor_id = ANY($6))
        OR (e.target_type = 'DEVICE' AND e.target_id = ANY($6))
        OR e.linked_device_id = ANY($6)
    )
    AND (cardinality($7::text[]) = 0 OR e.action_code = ANY($7))
    AND (
        $8::timestamptz IS NULL
        OR (e.occurred_at, e.event_id) < ($8::timestamptz, $9::text)
    )
ORDER BY e.occurred_at DESC, e.event_id DESC
LIMIT $10
"#;

pub(crate) const DETAIL_EVENT: &str = r#"
SELECT
    e.event_id,
    e.occurred_at,
    e.action_code,
    e.actor_type,
    e.actor_id,
    e.actor_name,
    e.target_type,
    e.target_id,
    e.target_name,
    e.details
FROM company_audit_events AS e
WHERE
    e.company_id = $1
    AND e.event_id = $2
    AND e.occurred_at >= $3
    AND e.occurred_at < $4
    AND (
        cardinality($5::text[]) = 0
        OR (e.actor_type = 'EMPLOYEE' AND e.actor_id = ANY($5))
        OR (e.target_type = 'EMPLOYEE' AND e.target_id = ANY($5))
    )
    AND (
        cardinality($6::text[]) = 0
        OR (e.actor_type = 'DEVICE' AND e.actor_id = ANY($6))
        OR (e.target_type = 'DEVICE' AND e.target_id = ANY($6))
        OR e.linked_device_id = ANY($6)
    )
    AND (cardinality($7::text[]) = 0 OR e.action_code = ANY($7))
LIMIT 1
"#;

pub(crate) const INSERT_CATALOG_REVISION: &str = r#"
INSERT INTO company_audit_catalog_revisions (
    revision_id,
    company_id,
    kind,
    search,
    expires_at
)
VALUES ($1, $2, $3, $4, clock_timestamp() + interval '15 minutes')
"#;

pub(crate) const MATERIALIZE_EMPLOYEES: &str = r#"
WITH participants AS (
    SELECT m.user_id::text AS id
    FROM memberships AS m
    WHERE m.company_id = $1
    UNION
    SELECT e.actor_id
    FROM company_audit_events AS e
    WHERE
        e.company_id = $1
        AND e.actor_type = 'EMPLOYEE'
        AND e.actor_id IS NOT NULL
    UNION
    SELECT e.target_id
    FROM company_audit_events AS e
    WHERE
        e.company_id = $1
        AND e.target_type = 'EMPLOYEE'
        AND e.target_id IS NOT NULL
),

resolved AS (
    SELECT
        p.id,
        CASE
            WHEN m.user_id IS NOT NULL
                THEN
                    COALESCE(
                        NULLIF(m.full_name, ''), a.email, snap.name, p.id
                    )
            ELSE COALESCE(snap.name, a.email, p.id)
        END AS label,
        NULLIF(m.position, '') AS secondary_label,
        CASE WHEN m.user_id IS NULL THEN 'DELETED' ELSE NULL END AS status
    FROM participants AS p
    LEFT JOIN accounts AS a ON a.id::text = p.id
    LEFT JOIN memberships AS m
        ON m.user_id = a.id AND m.company_id = $1
    LEFT JOIN LATERAL (
        SELECT names.name
        FROM (
            SELECT
                e.actor_name AS name,
                e.publication_number
            FROM company_audit_events AS e
            WHERE
                e.company_id = $1
                AND e.actor_type = 'EMPLOYEE'
                AND e.actor_id = p.id
                AND e.actor_name IS NOT NULL
            UNION ALL
            SELECT
                e.target_name,
                e.publication_number
            FROM company_audit_events AS e
            WHERE
                e.company_id = $1
                AND e.target_type = 'EMPLOYEE'
                AND e.target_id = p.id
                AND e.target_name IS NOT NULL
        ) AS names
        ORDER BY names.publication_number DESC
        LIMIT 1
    ) AS snap ON TRUE
)

INSERT INTO company_audit_catalog_items (
    revision_id,
    id,
    label,
    secondary_label,
    status,
    label_norm
)
SELECT
    $2,
    r.id,
    r.label,
    r.secondary_label,
    r.status,
    lower(btrim(r.label))
FROM resolved AS r
"#;

pub(crate) const MATERIALIZE_DEVICES: &str = r#"
WITH participants AS (
    SELECT d.id
    FROM devices AS d
    WHERE d.company_id = $1
    UNION
    SELECT e.actor_id
    FROM company_audit_events AS e
    WHERE
        e.company_id = $1
        AND e.actor_type = 'DEVICE'
        AND e.actor_id IS NOT NULL
    UNION
    SELECT e.target_id
    FROM company_audit_events AS e
    WHERE
        e.company_id = $1
        AND e.target_type = 'DEVICE'
        AND e.target_id IS NOT NULL
    UNION
    SELECT e.linked_device_id
    FROM company_audit_events AS e
    WHERE
        e.company_id = $1
        AND e.linked_device_id IS NOT NULL
),

resolved AS (
    SELECT
        p.id,
        COALESCE(d.name, snap.name, p.id) AS label,
        l.name AS secondary_label,
        CASE
            WHEN d.id IS NULL AND snap.name IS NOT NULL THEN 'DECOMMISSIONED'
            WHEN d.id IS NULL THEN 'HISTORICAL'
            ELSE NULL
        END AS status
    FROM participants AS p
    LEFT JOIN devices AS d
        ON d.company_id = $1 AND d.id = p.id
    LEFT JOIN locations AS l
        ON l.company_id = $1 AND l.id = d.location_id
    LEFT JOIN LATERAL (
        SELECT names.name
        FROM (
            SELECT
                e.target_name AS name,
                e.publication_number
            FROM company_audit_events AS e
            WHERE
                e.company_id = $1
                AND e.target_type = 'DEVICE'
                AND e.target_id = p.id
                AND e.target_name IS NOT NULL
            UNION ALL
            SELECT
                e.linked_device_name,
                e.publication_number
            FROM company_audit_events AS e
            WHERE
                e.company_id = $1
                AND e.linked_device_id = p.id
                AND e.linked_device_name IS NOT NULL
            UNION ALL
            SELECT
                e.actor_name,
                e.publication_number
            FROM company_audit_events AS e
            WHERE
                e.company_id = $1
                AND e.actor_type = 'DEVICE'
                AND e.actor_id = p.id
                AND e.actor_name IS NOT NULL
        ) AS names
        ORDER BY names.publication_number DESC
        LIMIT 1
    ) AS snap ON TRUE
)

INSERT INTO company_audit_catalog_items (
    revision_id,
    id,
    label,
    secondary_label,
    status,
    label_norm
)
SELECT
    $2,
    r.id,
    r.label,
    r.secondary_label,
    r.status,
    lower(btrim(r.label))
FROM resolved AS r
"#;

pub(crate) const SELECT_CATALOG_PAGE: &str = r#"
SELECT
    i.id,
    i.label,
    i.secondary_label,
    i.status,
    i.label_norm
FROM company_audit_catalog_items AS i
WHERE
    i.revision_id = $1
    AND ($2 = '' OR strpos(i.label_norm, $2) > 0)
    AND (
        $3::text IS NULL
        OR (i.label_norm, i.id) > ($3::text, $4::text)
    )
ORDER BY i.label_norm, i.id
LIMIT $5
"#;

pub(crate) const SELECT_CATALOG_REVISION_EXPIRED: &str = r#"
SELECT (
    expires_at <= clock_timestamp()
    OR created_at <= clock_timestamp() - interval '15 minutes'
)
FROM company_audit_catalog_revisions
WHERE revision_id = $1 AND company_id = $2 AND kind = $3 AND search = $4
"#;
