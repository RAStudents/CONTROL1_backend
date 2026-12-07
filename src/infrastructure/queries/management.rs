pub(crate) const MANAGEMENT_CLOCK: &str = "SELECT clock_timestamp()";

pub(crate) const COMPANY_SELECT_FOR_UPDATE: &str = r#"
SELECT
    id,
    name,
    business_timezone,
    max_employees,
    expires_at,
    restriction,
    restriction_details,
    vendor_permissions
FROM companies
WHERE id = $1
FOR UPDATE
"#;

pub(crate) const COMPANY_SELECT_BY_ID: &str = r#"
SELECT
    id,
    name,
    business_timezone,
    max_employees,
    expires_at,
    restriction,
    restriction_details,
    vendor_permissions
FROM companies
WHERE id = $1
"#;

pub(crate) const COMPANY_CARD_BY_ID: &str = r#"
SELECT
    c.id,
    c.name,
    c.business_timezone,
    c.max_employees,
    c.expires_at,
    c.restriction,
    c.restriction_details,
    (clock_timestamp() AT TIME ZONE c.business_timezone)::date AS local_today,
    (
        SELECT count(*)::int FROM memberships m
        WHERE
            m.company_id = c.id
            AND m.manual_state = 'ACTIVE'
            AND (
                m.expires_at IS NULL
                OR m.expires_at >= (clock_timestamp() AT TIME ZONE c.business_timezone)::date
            )
    ) AS active_employees_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'CRITICAL'
    ) AS error_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'WARNING'
    ) AS warning_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'UNKNOWN'
    ) AS unknown_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'OK'
    ) AS online_ok_count
FROM companies c
WHERE c.id = $1
"#;

pub(crate) const COMPANY_CARD_ALL: &str = r#"
SELECT
    c.id,
    c.name,
    c.business_timezone,
    c.max_employees,
    c.expires_at,
    c.restriction,
    c.restriction_details,
    (clock_timestamp() AT TIME ZONE c.business_timezone)::date AS local_today,
    (
        SELECT count(*)::int FROM memberships m
        WHERE
            m.company_id = c.id
            AND m.manual_state = 'ACTIVE'
            AND (
                m.expires_at IS NULL
                OR m.expires_at >= (clock_timestamp() AT TIME ZONE c.business_timezone)::date
            )
    ) AS active_employees_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'CRITICAL'
    ) AS error_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'WARNING'
    ) AS warning_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'UNKNOWN'
    ) AS unknown_count,
    (
        SELECT count(*)::int FROM devices d
        WHERE d.company_id = c.id AND d.health = 'OK'
    ) AS online_ok_count
FROM companies c
ORDER BY c.name, c.id
"#;

pub(crate) const COMPANY_INSERT: &str = r#"
INSERT INTO companies (
    id,
    name,
    business_timezone,
    max_employees,
    expires_at
)
VALUES ($1, $2, $3, $4, $5)
"#;

pub(crate) const COMPANY_UPDATE: &str = r#"
UPDATE companies
SET
    name = $2,
    business_timezone = $3,
    max_employees = $4,
    expires_at = $5,
    restriction = $6,
    restriction_details = $7
WHERE id = $1
"#;

pub(crate) const COMPANY_FREEZE: &str = r#"
UPDATE companies
SET restriction = $2, restriction_details = $3
WHERE id = $1
"#;

pub(crate) const COMPANY_UNFREEZE: &str = r#"
UPDATE companies
SET restriction = NULL, restriction_details = NULL
WHERE id = $1
"#;

pub(crate) const USER_SELECT_BY_ID: &str = r#"
SELECT
    id,
    email,
    frozen,
    admin_note,
    global_permissions,
    created_at,
    last_login_at,
    restriction_type,
    restriction_reason,
    restricted_at,
    restriction_until_at,
    support_contact
FROM accounts
WHERE id = $1
"#;

pub(crate) const USER_SELECT_BY_ID_FOR_UPDATE: &str = r#"
SELECT
    id,
    email,
    frozen,
    admin_note,
    global_permissions,
    created_at,
    last_login_at,
    restriction_type,
    restriction_reason,
    restricted_at,
    restriction_until_at,
    support_contact
FROM accounts
WHERE id = $1
FOR UPDATE
"#;

pub(crate) const USER_SELECT_BY_EMAIL_FOR_UPDATE: &str = r#"
SELECT
    id,
    email,
    frozen,
    admin_note,
    global_permissions,
    created_at,
    last_login_at,
    restriction_type,
    restriction_reason,
    restricted_at,
    restriction_until_at,
    support_contact
FROM accounts
WHERE email = $1
FOR UPDATE
"#;

pub(crate) const USER_INSERT: &str = r#"
INSERT INTO accounts (id, email, password_hash, admin_note, global_permissions)
VALUES ($1, $2, $3, $4, $5)
ON CONFLICT (email) DO NOTHING
RETURNING id
"#;

pub(crate) const USER_UPDATE_GLOBAL: &str = r#"
UPDATE accounts
SET admin_note = $2, global_permissions = $3
WHERE id = $1
"#;

pub(crate) const USER_FREEZE: &str = r#"
UPDATE accounts
SET
    frozen = true,
    restriction_type = $2,
    restriction_reason = $3,
    restricted_at = $4,
    restriction_until_at = $5,
    support_contact = $6
WHERE id = $1
"#;

pub(crate) const USER_UNFREEZE: &str = r#"
UPDATE accounts
SET
    frozen = false,
    restriction_type = NULL,
    restriction_reason = NULL,
    restricted_at = NULL,
    restriction_until_at = NULL,
    support_contact = NULL
WHERE id = $1
"#;

pub(crate) const USER_REVOKE_SESSIONS: &str = r#"
UPDATE sessions
SET revoked_at = clock_timestamp()
WHERE user_id = $1 AND revoked_at IS NULL
"#;

pub(crate) const GLOBAL_ADMIN_OTHER_COUNT: &str = r#"
SELECT count(*)::int
FROM accounts
WHERE
    id <> $1
    AND frozen = false
    AND 'GLOBAL_USERS_MANAGE' = ANY(global_permissions)
"#;

pub(crate) const USER_LIST_GLOBAL: &str = r#"
SELECT
    a.id,
    a.email,
    a.frozen,
    a.last_login_at,
    a.global_permissions,
    a.admin_note,
    a.created_at,
    COALESCE(m.membership_count, 0)::int AS membership_count,
    COALESCE(m.company_names, '[]'::jsonb) AS company_names,
    EXISTS(
        SELECT 1 FROM support_grants sg
        WHERE
            sg.user_id = a.id
            AND sg.revoked_at IS NULL
            AND (sg.expires_at IS NULL OR sg.expires_at > clock_timestamp())
    ) AS has_active_support_grant
FROM accounts a
LEFT JOIN (
    SELECT
        m.user_id,
        count(*)::int AS membership_count,
        jsonb_agg(c.name ORDER BY c.name, c.id) AS company_names
    FROM memberships m
    JOIN companies c ON c.id = m.company_id
    GROUP BY m.user_id
) m ON m.user_id = a.id
WHERE
    (
        $1::text IS NULL
        OR strpos(lower(a.email), lower($1)) > 0
        OR strpos(lower(COALESCE(a.admin_note, '')), lower($1)) > 0
        OR EXISTS (
            SELECT 1 FROM memberships sm
            JOIN companies sc ON sc.id = sm.company_id
            WHERE
                sm.user_id = a.id
                AND (
                    strpos(lower(sm.full_name), lower($1)) > 0
                    OR strpos(lower(sc.name), lower($1)) > 0
                )
        )
    )
    AND ($2 = 'ALL' OR a.frozen = ($2 = 'FROZEN'))
    AND (
        $3 = 'ALL'
        OR ($3 = 'PENDING' AND a.last_login_at IS NULL)
        OR ($3 = 'LOGGED_IN' AND a.last_login_at IS NOT NULL)
    )
    AND (
        $4 = 'ALL'
        OR ($4 = 'GLOBAL_ADMIN' AND COALESCE(cardinality(a.global_permissions), 0) > 0)
        OR ($4 = 'NO_COMPANIES' AND COALESCE(m.membership_count, 0) = 0)
        OR (
            $4 = 'HAS_SUPPORT_GRANT'
            AND EXISTS (
                SELECT 1 FROM support_grants sg
                WHERE
                    sg.user_id = a.id
                    AND sg.revoked_at IS NULL
                    AND (sg.expires_at IS NULL OR sg.expires_at > clock_timestamp())
            )
        )
    )
    AND (
        $5 <> 'EMAIL_ASC'
        OR $7::text IS NULL
        OR (a.email, a.id) > ($7::text, $11::uuid)
    )
    AND (
        $5 <> 'CREATED_DESC'
        OR $8::timestamptz IS NULL
        OR (a.created_at, a.id) < ($8::timestamptz, $11::uuid)
    )
    AND (
        $5 <> 'LAST_LOGIN_DESC'
        OR $9::boolean IS NULL
        OR CASE
            WHEN $9::boolean
                THEN (
                    a.last_login_at IS NULL
                    OR a.last_login_at < $10::timestamptz
                    OR (a.last_login_at = $10::timestamptz AND a.id < $11::uuid)
                )
            ELSE (a.last_login_at IS NULL AND a.id < $11::uuid)
        END
    )
ORDER BY
    CASE WHEN $5 = 'EMAIL_ASC' THEN a.email END ASC,
    CASE WHEN $5 = 'EMAIL_ASC' THEN a.id END ASC,
    CASE WHEN $5 = 'CREATED_DESC' THEN a.created_at END DESC,
    CASE WHEN $5 = 'CREATED_DESC' THEN a.id END DESC,
    CASE WHEN $5 = 'LAST_LOGIN_DESC' THEN a.last_login_at END DESC NULLS LAST,
    CASE WHEN $5 = 'LAST_LOGIN_DESC' THEN a.id END DESC
LIMIT $6
"#;

pub(crate) const USER_MEMBERSHIPS: &str = r#"
SELECT
    c.id AS company_id,
    c.name AS company_name,
    c.business_timezone,
    c.max_employees,
    c.restriction,
    c.expires_at AS company_expires_at,
    m.full_name,
    m.position,
    m.manual_state,
    m.expires_at,
    COALESCE(m.permissions, '{}'::text[]) AS permissions,
    m.role,
    COALESCE(r.permissions, '{}'::text[]) AS role_permissions,
    (
        m.expires_at IS NOT NULL
        AND m.expires_at < (clock_timestamp() AT TIME ZONE c.business_timezone)::date
    ) AS is_expired,
    (
        SELECT count(*)::int FROM memberships am
        WHERE
            am.company_id = c.id
            AND am.manual_state = 'ACTIVE'
            AND (
                am.expires_at IS NULL
                OR am.expires_at >= (clock_timestamp() AT TIME ZONE c.business_timezone)::date
            )
    ) AS active_employees_count
FROM memberships m
JOIN companies c ON c.id = m.company_id
LEFT JOIN tenant_roles r ON r.company_id = m.company_id AND r.name = m.role
WHERE m.user_id = $1
ORDER BY c.name, c.id
"#;

pub(crate) const USER_SUPPORT_GRANTS: &str = r#"
SELECT
    sg.grant_id,
    sg.company_id,
    c.name AS company_name,
    sg.mode,
    sg.support_permissions,
    sg.ticket_reference,
    sg.allow_billing_override,
    sg.granted_by_user_id,
    sg.granted_at,
    sg.expires_at,
    sg.revoked_at
FROM support_grants sg
JOIN companies c ON c.id = sg.company_id
WHERE sg.user_id = $1
ORDER BY sg.granted_at DESC, sg.grant_id DESC
"#;

pub(crate) const MEMBERSHIP_SELECT_FOR_UPDATE: &str = r#"
SELECT
    m.user_id,
    m.company_id,
    m.full_name,
    m.position,
    m.manual_state,
    m.expires_at,
    COALESCE(m.permissions, '{}'::text[]) AS permissions,
    m.role
FROM memberships m
WHERE m.user_id = $1 AND m.company_id = $2
FOR UPDATE
"#;

pub(crate) const MEMBERSHIP_EXISTS_LOCK: &str = r#"
SELECT user_id
FROM memberships
WHERE user_id = $1 AND company_id = $2
FOR UPDATE
"#;

pub(crate) const MEMBERSHIP_INSERT: &str = r#"
INSERT INTO memberships (
    user_id,
    company_id,
    permissions,
    role,
    full_name,
    position,
    manual_state,
    expires_at,
    created_at,
    updated_at
)
VALUES ($1, $2, $3, NULL, $4, $5, 'ACTIVE', $6, clock_timestamp(), clock_timestamp())
"#;

pub(crate) const MEMBERSHIP_UPDATE: &str = r#"
UPDATE memberships
SET
    full_name = $3,
    position = $4,
    expires_at = $5,
    permissions = $6,
    role = $7,
    updated_at = clock_timestamp()
WHERE user_id = $1 AND company_id = $2
"#;

pub(crate) const MEMBERSHIP_UPDATE_STATE: &str = r#"
UPDATE memberships
SET manual_state = $3, updated_at = clock_timestamp()
WHERE user_id = $1 AND company_id = $2
"#;

pub(crate) const MEMBERSHIP_DELETE: &str = r#"
DELETE FROM memberships
WHERE user_id = $1 AND company_id = $2
"#;

pub(crate) const MEMBERSHIP_TRANSFER: &str = r#"
UPDATE memberships
SET user_id = $3, updated_at = clock_timestamp()
WHERE user_id = $1 AND company_id = $2
"#;

pub(crate) const MEMBERSHIP_ACTIVE_COUNT: &str = r#"
SELECT count(*)::int
FROM memberships
WHERE
    company_id = $1
    AND manual_state = 'ACTIVE'
    AND (expires_at IS NULL OR expires_at >= $2::date)
"#;

pub(crate) const MEMBERSHIP_OTHER_ADMIN_COUNT: &str = r#"
SELECT count(*)::int
FROM memberships m
JOIN accounts a ON a.id = m.user_id
LEFT JOIN tenant_roles r ON r.company_id = m.company_id AND r.name = m.role
WHERE
    m.company_id = $1
    AND m.user_id <> $2
    AND m.manual_state = 'ACTIVE'
    AND m.expires_at IS NULL
    AND a.frozen = false
    AND 'USERS_MANAGE' = ANY(
        COALESCE(m.permissions, '{}'::text[]) || COALESCE(r.permissions, '{}'::text[])
    )
"#;

pub(crate) const COMPANY_MEMBERS_LIST: &str = r#"
SELECT
    a.id AS user_id,
    a.email,
    a.frozen,
    a.last_login_at,
    a.global_permissions,
    m.full_name,
    m.position,
    m.manual_state,
    m.expires_at,
    COALESCE(m.permissions, '{}'::text[]) AS permissions,
    m.role,
    COALESCE(r.permissions, '{}'::text[]) AS role_permissions
FROM memberships m
JOIN accounts a ON a.id = m.user_id
LEFT JOIN tenant_roles r ON r.company_id = m.company_id AND r.name = m.role
WHERE m.company_id = $1
ORDER BY lower(a.email), a.id
"#;

pub(crate) const COMPANY_ACTIVE_SUPPORT_GRANTS: &str = r#"
SELECT
    sg.grant_id,
    sg.user_id,
    a.email,
    sg.mode,
    sg.support_permissions,
    sg.ticket_reference,
    sg.allow_billing_override,
    sg.granted_by_user_id,
    gb.email AS granted_by_email,
    sg.granted_at,
    sg.expires_at
FROM support_grants sg
JOIN accounts a ON a.id = sg.user_id
LEFT JOIN accounts gb ON gb.id = sg.granted_by_user_id
WHERE
    sg.company_id = $1
    AND sg.revoked_at IS NULL
    AND (sg.expires_at IS NULL OR sg.expires_at > clock_timestamp())
ORDER BY sg.granted_at DESC, sg.grant_id DESC
"#;

pub(crate) const SUPPORT_GRANT_SELECT_ACTIVE_DETAILS: &str = r#"
SELECT
    sg.grant_id,
    sg.mode,
    sg.support_permissions,
    sg.allow_billing_override,
    sg.expires_at,
    sg.revoked_at
FROM support_grants sg
WHERE
    sg.company_id = $1
    AND sg.user_id = $2
    AND sg.revoked_at IS NULL
    AND (sg.expires_at IS NULL OR sg.expires_at > clock_timestamp())
ORDER BY sg.granted_at DESC, sg.grant_id DESC
LIMIT 1
"#;

pub(crate) const SUPPORT_GRANT_SELECT_COMPANY: &str = r#"
SELECT company_id
FROM support_grants
WHERE grant_id = $1 AND user_id = $2
"#;

pub(crate) const SUPPORT_GRANT_SELECT_FOR_UPDATE: &str = r#"
SELECT
    sg.grant_id,
    sg.company_id,
    c.name AS company_name,
    sg.user_id,
    sg.mode,
    sg.support_permissions,
    sg.ticket_reference,
    sg.allow_billing_override,
    sg.granted_by_user_id,
    sg.granted_at,
    sg.expires_at,
    sg.revoked_at
FROM support_grants sg
JOIN companies c ON c.id = sg.company_id
WHERE sg.grant_id = $1 AND sg.user_id = $2
FOR UPDATE OF sg
"#;

pub(crate) const SUPPORT_GRANT_SELECT_ACTIVE_FOR_PAIR: &str = r#"
SELECT sg.grant_id
FROM support_grants sg
WHERE
    sg.user_id = $1
    AND sg.company_id = $2
    AND sg.revoked_at IS NULL
    AND (sg.expires_at IS NULL OR sg.expires_at > clock_timestamp())
LIMIT 1
"#;

pub(crate) const SUPPORT_GRANT_INSERT: &str = r#"
INSERT INTO support_grants (
    grant_id,
    company_id,
    user_id,
    mode,
    support_permissions,
    ticket_reference,
    allow_billing_override,
    granted_by_user_id,
    granted_at,
    expires_at,
    revoked_at
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, clock_timestamp(), $9, NULL)
"#;

pub(crate) const SUPPORT_GRANT_UPDATE: &str = r#"
UPDATE support_grants
SET
    mode = $3,
    support_permissions = $4,
    ticket_reference = $5,
    allow_billing_override = $6,
    expires_at = $7
WHERE grant_id = $1 AND user_id = $2
"#;

pub(crate) const SUPPORT_GRANT_REVOKE: &str = r#"
UPDATE support_grants
SET revoked_at = clock_timestamp()
WHERE grant_id = $1 AND user_id = $2 AND revoked_at IS NULL
"#;

pub(crate) const IDEMPOTENCY_TRY_LOCK: &str =
    "SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))";

pub(crate) const IDEMPOTENCY_LOCK: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

pub(crate) const IDEMPOTENCY_DELETE_EXPIRED: &str = r#"
DELETE FROM access_idempotency_keys
WHERE
    user_id = $1
    AND scope = $2
    AND endpoint = $3
    AND idempotency_key = $4
    AND expires_at <= clock_timestamp()
"#;

pub(crate) const IDEMPOTENCY_SELECT: &str = r#"
SELECT
    payload_hash,
    response_code,
    response_body
FROM access_idempotency_keys
WHERE
    user_id = $1
    AND scope = $2
    AND endpoint = $3
    AND idempotency_key = $4
"#;

pub(crate) const IDEMPOTENCY_INSERT: &str = r#"
INSERT INTO access_idempotency_keys (
    user_id,
    scope,
    endpoint,
    idempotency_key,
    payload_hash,
    response_code,
    response_body,
    expires_at
)
VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp() + interval '24 hours')
"#;

pub(crate) const OUTBOX_INSERT: &str = r#"
INSERT INTO credential_delivery_outbox (id, user_id, email, event_type)
VALUES ($1, $2, $3, $4)
"#;

pub(crate) const OUTBOX_RESEND_COOLDOWN: &str = r#"
SELECT EXISTS(
    SELECT 1 FROM credential_delivery_outbox
    WHERE
        user_id = $1
        AND event_type = 'CREDENTIALS_RESEND'
        AND created_at > clock_timestamp() - interval '60 seconds'
)
"#;

pub(crate) const HISTORY_INSERT: &str = r#"
INSERT INTO user_history_events (
    action,
    actor_user_id,
    actor_email,
    company_id,
    company_name,
    target_user_id,
    target_email,
    target_name,
    summary,
    changed_fields
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
"#;

pub(crate) const HISTORY_SELECT_COMPANY: &str = r#"
SELECT
    id,
    occurred_at,
    action,
    actor_user_id,
    actor_email,
    company_id,
    company_name,
    target_user_id,
    summary,
    changed_fields
FROM user_history_events
WHERE
    company_id = $1
    AND target_user_id = $2
    AND (
        $4::timestamptz IS NULL
        OR (occurred_at, id) < ($4::timestamptz, $5::bigint)
    )
ORDER BY occurred_at DESC, id DESC
LIMIT $3
"#;

pub(crate) const HISTORY_SELECT_GLOBAL: &str = r#"
SELECT
    id,
    occurred_at,
    action,
    actor_user_id,
    actor_email,
    company_id,
    company_name,
    target_user_id,
    summary,
    changed_fields
FROM user_history_events
WHERE
    target_user_id = $1
    AND (
        $3::timestamptz IS NULL
        OR (occurred_at, id) < ($3::timestamptz, $4::bigint)
    )
ORDER BY occurred_at DESC, id DESC
LIMIT $2
"#;
