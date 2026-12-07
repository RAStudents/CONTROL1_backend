-- User, membership, company dashboard and credential outbox management.

ALTER TABLE accounts
ADD COLUMN IF NOT EXISTS admin_note text,
ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
ADD COLUMN IF NOT EXISTS last_login_at timestamptz,
ADD COLUMN IF NOT EXISTS restriction_type text,
ADD COLUMN IF NOT EXISTS restriction_reason text,
ADD COLUMN IF NOT EXISTS restricted_at timestamptz,
ADD COLUMN IF NOT EXISTS restriction_until_at timestamptz,
ADD COLUMN IF NOT EXISTS support_contact text;

UPDATE accounts
SET
    global_permissions = (
        SELECT array_agg(permission ORDER BY permission)
        FROM (
            SELECT DISTINCT permission
            FROM
                unnest(
                    array_cat(
                        global_permissions,
                        CASE
                            WHEN 'COMPANIES_MANAGE' = ANY(global_permissions)
                                THEN
                                    ARRAY[
                                        'COMPANIES_CREATE', 'COMPANIES_UPDATE', 'COMPANIES_FREEZE'
                                    ]
                            ELSE ARRAY[]::text[]
                        END
                    )
                ) AS expanded (permission)
            WHERE permission <> 'COMPANIES_MANAGE'
        ) AS normalized
    )
WHERE 'COMPANIES_MANAGE' = ANY(global_permissions);

ALTER TABLE companies
ADD COLUMN IF NOT EXISTS max_employees integer NOT NULL DEFAULT 1,
ADD COLUMN IF NOT EXISTS expires_at date;

UPDATE companies
SET max_employees = GREATEST(
    max_employees,
    (
        SELECT count(*)::integer
        FROM memberships
        WHERE memberships.company_id = companies.id
    ),
    1
);

ALTER TABLE companies
DROP CONSTRAINT IF EXISTS companies_restriction_check;

ALTER TABLE companies
ADD CONSTRAINT chk_companies_restriction CHECK (
    restriction IN (
        'BILLING_DEBT', 'MAINTENANCE', 'ADMIN_BLOCKED',
        'TERMS_VIOLATION', 'SECURITY_COMPROMISE', 'OTHER'
    )
);

ALTER TABLE companies
DROP CONSTRAINT IF EXISTS chk_companies_max_employees;

ALTER TABLE companies
ADD CONSTRAINT chk_companies_max_employees CHECK (max_employees >= 1);

ALTER TABLE memberships
ADD COLUMN IF NOT EXISTS full_name text NOT NULL DEFAULT '',
ADD COLUMN IF NOT EXISTS position text,
ADD COLUMN IF NOT EXISTS manual_state text NOT NULL DEFAULT 'ACTIVE',
ADD COLUMN IF NOT EXISTS expires_at date,
ADD COLUMN IF NOT EXISTS created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
ADD COLUMN IF NOT EXISTS updated_at timestamptz NOT NULL DEFAULT clock_timestamp();

ALTER TABLE memberships
DROP CONSTRAINT IF EXISTS chk_memberships_manual_state;

ALTER TABLE memberships
ADD CONSTRAINT chk_memberships_manual_state CHECK (manual_state IN ('ACTIVE', 'SUSPENDED'));

ALTER TABLE support_grants
DROP CONSTRAINT IF EXISTS support_grants_company_id_user_id_key;

ALTER TABLE support_grants
ALTER COLUMN expires_at DROP NOT NULL,
ALTER COLUMN ticket_reference DROP NOT NULL;

ALTER TABLE support_grants
ADD COLUMN IF NOT EXISTS support_permissions text[] NOT NULL DEFAULT ARRAY[
    'DEVICE_DIAGNOSTICS', 'DEVICE_RESTART', 'TOKEN_ROTATE'
];

UPDATE support_grants
SET mode = 'ENGINEERING_SUPPORT'
WHERE mode = 'SUPPORT';

ALTER TABLE support_grants
DROP CONSTRAINT IF EXISTS support_grants_check;

ALTER TABLE support_grants
ADD CONSTRAINT chk_support_grants_expiry
CHECK (expires_at IS NULL OR expires_at > granted_at);

CREATE INDEX IF NOT EXISTS idx_support_grants_user_company
ON support_grants (user_id, company_id, revoked_at, expires_at);

CREATE TABLE IF NOT EXISTS access_idempotency_keys (
    user_id uuid NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    scope text NOT NULL,
    endpoint text NOT NULL,
    idempotency_key text NOT NULL,
    payload_hash text NOT NULL,
    status text NOT NULL DEFAULT 'COMPLETED' CHECK (status = 'COMPLETED'),
    response_code integer NOT NULL,
    response_body jsonb,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (user_id, scope, endpoint, idempotency_key)
);

CREATE INDEX IF NOT EXISTS idx_access_idempotency_keys_expires_at
ON access_idempotency_keys (expires_at);

CREATE TABLE IF NOT EXISTS user_history_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    action text NOT NULL,
    actor_user_id uuid,
    actor_email text,
    company_id uuid,
    company_name text,
    target_user_id uuid NOT NULL,
    target_email text,
    target_name text,
    summary text NOT NULL,
    changed_fields jsonb NOT NULL DEFAULT '{}'::jsonb
    CONSTRAINT chk_user_history_changed_fields CHECK (jsonb_typeof(changed_fields) = 'object')
);

CREATE INDEX IF NOT EXISTS idx_user_history_target
ON user_history_events (target_user_id, occurred_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_user_history_company_target
ON user_history_events (company_id, target_user_id, occurred_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS credential_delivery_outbox (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    email text NOT NULL,
    event_type text NOT NULL CHECK (event_type IN ('ACCOUNT_CREATED', 'CREDENTIALS_RESEND')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    processed_at timestamptz,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_credential_delivery_created
ON credential_delivery_outbox (user_id)
WHERE event_type = 'ACCOUNT_CREATED';

CREATE INDEX IF NOT EXISTS idx_credential_delivery_pending
ON credential_delivery_outbox (created_at, id)
WHERE processed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_credential_delivery_user
ON credential_delivery_outbox (user_id, event_type, created_at DESC);
