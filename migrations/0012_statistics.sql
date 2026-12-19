-- Statistics input tables populated by trusted external ingestion sources.
-- Rows are intentionally explicit: no observation, coefficient or type
-- correspondence is fabricated when the source has not supplied it.

CREATE TABLE IF NOT EXISTS statistics_source_status (
    company_id uuid PRIMARY KEY REFERENCES companies ON DELETE CASCADE,
    available boolean NOT NULL DEFAULT true,
    reason text NULL,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE IF NOT EXISTS statistics_type_groups (
    canonical_id text PRIMARY KEY CHECK (char_length(canonical_id) BETWEEN 1 AND 64),
    label text NOT NULL CHECK (char_length(label) BETWEEN 1 AND 256)
);

CREATE TABLE IF NOT EXISTS statistics_type_mappings (
    company_id uuid NOT NULL REFERENCES companies ON DELETE CASCADE,
    event_type_id text NOT NULL,
    canonical_id text NOT NULL REFERENCES statistics_type_groups ON DELETE CASCADE,
    PRIMARY KEY (company_id, event_type_id),
    FOREIGN KEY (company_id, event_type_id)
    REFERENCES event_types (company_id, id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS statistics_observation_days (
    company_id uuid NOT NULL REFERENCES companies ON DELETE CASCADE,
    local_date date NOT NULL,
    location_id text NOT NULL,
    device_id text NOT NULL,
    coverage text NOT NULL CHECK (coverage IN ('COMPLETE', 'PARTIAL')),
    PRIMARY KEY (company_id, local_date, location_id, device_id)
);

CREATE TABLE IF NOT EXISTS statistics_observation_volumes (
    company_id uuid NOT NULL,
    local_date date NOT NULL,
    location_id text NOT NULL,
    device_id text NOT NULL,
    direction text NOT NULL CHECK (direction IN ('SAFETY', 'QUALITY')),
    volume numeric(18, 6) NOT NULL CHECK (volume >= 0),
    unit text NOT NULL CHECK (char_length(unit) BETWEEN 1 AND 64),
    PRIMARY KEY (company_id, local_date, location_id, device_id, direction),
    FOREIGN KEY (company_id, local_date, location_id, device_id)
    REFERENCES statistics_observation_days (company_id, local_date, location_id, device_id)
    ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS statistics_observation_hours (
    company_id uuid NOT NULL,
    local_date date NOT NULL,
    hour smallint NOT NULL CHECK (hour BETWEEN 0 AND 23),
    occurrence smallint NOT NULL CHECK (occurrence BETWEEN 1 AND 2),
    location_id text NOT NULL,
    device_id text NOT NULL,
    PRIMARY KEY (company_id, local_date, hour, occurrence, location_id, device_id),
    FOREIGN KEY (company_id, local_date, location_id, device_id)
    REFERENCES statistics_observation_days (company_id, local_date, location_id, device_id)
    ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS statistics_event_weights (
    company_id uuid NOT NULL REFERENCES companies ON DELETE CASCADE,
    event_type_id text NOT NULL,
    category_code text NOT NULL,
    direction text NOT NULL CHECK (direction IN ('SAFETY', 'QUALITY')),
    coefficient numeric(18, 6) NULL CHECK (coefficient IS NULL OR coefficient >= 0),
    version text NOT NULL CHECK (char_length(version) BETWEEN 1 AND 64),
    valid_from timestamptz NOT NULL,
    valid_to timestamptz NULL,
    PRIMARY KEY (company_id, event_type_id, category_code, direction, valid_from),
    CHECK (valid_to IS NULL OR valid_to > valid_from)
);

CREATE INDEX IF NOT EXISTS idx_statistics_event_weights_lookup
ON statistics_event_weights (company_id, event_type_id, category_code, direction, valid_from);

CREATE TABLE IF NOT EXISTS statistics_snapshots (
    snapshot_id text PRIMARY KEY,
    user_id uuid NOT NULL,
    query_json jsonb NOT NULL,
    response_json jsonb NOT NULL,
    metadata_json jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_statistics_snapshots_expiry
ON statistics_snapshots (expires_at);

CREATE TABLE IF NOT EXISTS statistics_snapshot_rows (
    snapshot_id text NOT NULL REFERENCES statistics_snapshots ON DELETE CASCADE,
    side text NOT NULL CHECK (side IN ('PRIMARY', 'COMPARISON')),
    row_id text NOT NULL,
    group_kind text NOT NULL CHECK (group_kind IN ('TYPES', 'PLACES', 'COMBINATIONS')),
    type_ref text NULL,
    place_ref text NULL,
    title text NOT NULL,
    note text NOT NULL,
    count integer NOT NULL CHECK (count >= 0),
    codes jsonb NOT NULL DEFAULT '[]'::jsonb,
    PRIMARY KEY (snapshot_id, side, row_id)
);

CREATE TABLE IF NOT EXISTS statistics_snapshot_events (
    snapshot_id text NOT NULL REFERENCES statistics_snapshots ON DELETE CASCADE,
    side text NOT NULL CHECK (side IN ('PRIMARY', 'COMPARISON')),
    company_id uuid NOT NULL,
    event_id text NOT NULL,
    occurred_at timestamptz NOT NULL,
    local_date date NOT NULL,
    local_hour smallint NOT NULL CHECK (local_hour BETWEEN 0 AND 23),
    local_occurrence smallint NOT NULL CHECK (local_occurrence BETWEEN 1 AND 2),
    event_type_id text NOT NULL,
    event_type_name text NOT NULL,
    category_code text NOT NULL,
    location_id text NOT NULL,
    location_name text NOT NULL,
    device_id text NOT NULL,
    device_name text NOT NULL,
    type_option_id text NOT NULL,
    place_option_id text NOT NULL,
    status text NOT NULL,
    is_erroneous boolean NOT NULL,
    PRIMARY KEY (snapshot_id, side, company_id, event_id)
);

CREATE INDEX IF NOT EXISTS idx_statistics_snapshot_events_row
ON statistics_snapshot_events (
    snapshot_id,
    side,
    type_option_id,
    place_option_id,
    occurred_at DESC,
    event_id DESC
);
