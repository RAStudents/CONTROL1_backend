-- Device monitoring input tables are populated by trusted external ingestion
-- sources. Constraints below enforce the schema whitelist, ranges and threshold
-- ordering for those direct database writes as well as API event ingestion.

ALTER TABLE events
ADD COLUMN IF NOT EXISTS event_code text,
ADD COLUMN IF NOT EXISTS device_snapshot jsonb,
ADD COLUMN IF NOT EXISTS performance jsonb;

CREATE INDEX IF NOT EXISTS idx_events_company_device_occurred
ON events (company_id, device_id, occurred_at DESC, id ASC);

CREATE OR REPLACE FUNCTION monitoring_metric_number(
    value jsonb,
    minimum double precision,
    maximum double precision
) RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN value IS NULL OR jsonb_typeof(value) = 'null' THEN true
        WHEN jsonb_typeof(value) <> 'number' THEN false
        ELSE
            (value #>> '{}')::double precision >= minimum
            AND (value #>> '{}')::double precision <= maximum
    END
$$;

CREATE OR REPLACE FUNCTION monitoring_metric_integer(
    value jsonb,
    minimum numeric
) RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN value IS NULL OR jsonb_typeof(value) = 'null' THEN true
        WHEN jsonb_typeof(value) <> 'number' THEN false
        ELSE
            (value #>> '{}')::numeric = trunc((value #>> '{}')::numeric)
            AND (value #>> '{}')::numeric >= minimum
    END
$$;

CREATE OR REPLACE FUNCTION monitoring_group_valid(
    group_name text,
    value jsonb
) RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN value IS NULL OR jsonb_typeof(value) = 'null' THEN true
        WHEN jsonb_typeof(value) <> 'object' THEN false
        ELSE
            CASE group_name
                WHEN 'cpu' THEN
                    NOT EXISTS (
                        SELECT 1
                        FROM jsonb_each(value) AS item(key, metric)
                        WHERE item.key NOT IN ('usage_percent', 'temperature_c')
                    )
                    AND monitoring_metric_number(value -> 'usage_percent', 0, 100)
                    AND monitoring_metric_number(
                        value -> 'temperature_c',
                        '-Infinity'::double precision,
                        'Infinity'::double precision
                    )
                WHEN 'gpu' THEN
                    NOT EXISTS (
                        SELECT 1
                        FROM jsonb_each(value) AS item(key, metric)
                        WHERE item.key NOT IN (
                            'usage_percent',
                            'temperature_c',
                            'memory_usage_percent'
                        )
                    )
                    AND monitoring_metric_number(value -> 'usage_percent', 0, 100)
                    AND monitoring_metric_number(
                        value -> 'temperature_c',
                        '-Infinity'::double precision,
                        'Infinity'::double precision
                    )
                    AND monitoring_metric_number(
                        value -> 'memory_usage_percent',
                        0,
                        100
                    )
                WHEN 'memory' THEN
                    NOT EXISTS (
                        SELECT 1
                        FROM jsonb_each(value) AS item(key, metric)
                        WHERE item.key NOT IN ('usage_percent', 'used_mb', 'total_mb')
                    )
                    AND monitoring_metric_number(value -> 'usage_percent', 0, 100)
                    AND monitoring_metric_integer(value -> 'used_mb', 0)
                    AND monitoring_metric_integer(value -> 'total_mb', 1)
                WHEN 'storage' THEN
                    NOT EXISTS (
                        SELECT 1
                        FROM jsonb_each(value) AS item(key, metric)
                        WHERE item.key NOT IN ('usage_percent')
                    )
                    AND monitoring_metric_number(value -> 'usage_percent', 0, 100)
                WHEN 'network' THEN
                    NOT EXISTS (
                        SELECT 1
                        FROM jsonb_each(value) AS item(key, metric)
                        WHERE item.key NOT IN ('rssi_dbm', 'latency_ms')
                    )
                    AND monitoring_metric_number(
                        value -> 'rssi_dbm',
                        '-Infinity'::double precision,
                        'Infinity'::double precision
                    )
                    AND monitoring_metric_number(value -> 'latency_ms', 0, 'Infinity')
                ELSE false
            END
    END
$$;

CREATE OR REPLACE FUNCTION monitoring_health_valid(value jsonb)
RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN value IS NULL OR jsonb_typeof(value) <> 'object' THEN false
        ELSE
            NOT EXISTS (
                SELECT 1
                FROM jsonb_each(value) AS item(key, metric)
                WHERE item.key NOT IN ('cpu', 'gpu', 'memory', 'storage', 'network')
            )
            AND monitoring_group_valid('cpu', value -> 'cpu')
            AND monitoring_group_valid('gpu', value -> 'gpu')
            AND monitoring_group_valid('memory', value -> 'memory')
            AND monitoring_group_valid('storage', value -> 'storage')
            AND monitoring_group_valid('network', value -> 'network')
    END
$$;

CREATE OR REPLACE FUNCTION monitoring_performance_valid(value jsonb)
RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN value IS NULL OR jsonb_typeof(value) = 'null' THEN true
        WHEN jsonb_typeof(value) <> 'object' THEN false
        ELSE
            NOT EXISTS (
                SELECT 1
                FROM jsonb_each(value) AS item(key, metric)
                WHERE item.key NOT IN (
                    'fps_input',
                    'fps_processed',
                    'inference_latency_ms',
                    'capture_latency_ms',
                    'preprocess_latency_ms',
                    'postprocess_latency_ms',
                    'total_latency_ms'
                )
            )
            AND monitoring_metric_number(value -> 'fps_input', 0, 'Infinity')
            AND monitoring_metric_number(value -> 'fps_processed', 0, 'Infinity')
            AND monitoring_metric_number(
                value -> 'inference_latency_ms',
                0,
                'Infinity'
            )
            AND monitoring_metric_number(
                value -> 'capture_latency_ms',
                0,
                'Infinity'
            )
            AND monitoring_metric_number(
                value -> 'preprocess_latency_ms',
                0,
                'Infinity'
            )
            AND monitoring_metric_number(
                value -> 'postprocess_latency_ms',
                0,
                'Infinity'
            )
            AND monitoring_metric_number(
                value -> 'total_latency_ms',
                0,
                'Infinity'
            )
    END
$$;

CREATE OR REPLACE FUNCTION monitoring_snapshot_valid(value jsonb)
RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN value IS NULL OR jsonb_typeof(value) = 'null' THEN true
        WHEN jsonb_typeof(value) <> 'object' THEN false
        ELSE
            NOT EXISTS (
                SELECT 1
                FROM jsonb_each(value) AS item(key, metric)
                WHERE item.key NOT IN (
                    'captured_at',
                    'cpu',
                    'gpu',
                    'memory',
                    'storage',
                    'network'
                )
            )
            AND jsonb_typeof(value -> 'captured_at') = 'string'
            AND length(btrim(value ->> 'captured_at')) > 0
            AND monitoring_group_valid('cpu', value -> 'cpu')
            AND monitoring_group_valid('gpu', value -> 'gpu')
            AND monitoring_group_valid('memory', value -> 'memory')
            AND monitoring_group_valid('storage', value -> 'storage')
            AND monitoring_group_valid('network', value -> 'network')
    END
$$;

ALTER TABLE events
ADD CONSTRAINT chk_events_device_snapshot_valid
CHECK (device_snapshot IS NULL OR monitoring_snapshot_valid(device_snapshot));

ALTER TABLE events
ADD CONSTRAINT chk_events_performance_valid
CHECK (performance IS NULL OR monitoring_performance_valid(performance));

CREATE TABLE IF NOT EXISTS telemetry (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id uuid NOT NULL,
    device_id text NOT NULL,
    captured_at timestamptz NOT NULL,
    health jsonb NOT NULL CHECK (monitoring_health_valid(health)),
    performance jsonb NULL CHECK (monitoring_performance_valid(performance)),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (company_id, device_id) REFERENCES devices (company_id, id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_telemetry_company_device_captured
ON telemetry (company_id, device_id, captured_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS device_thresholds (
    company_id uuid NOT NULL,
    device_id text NOT NULL,
    metric_path text NOT NULL CHECK (char_length(metric_path) BETWEEN 1 AND 128),
    warning_at double precision NULL,
    critical_at double precision NULL,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_by uuid NULL,
    PRIMARY KEY (company_id, device_id, metric_path),
    FOREIGN KEY (company_id, device_id) REFERENCES devices (company_id, id) ON DELETE CASCADE,
    CHECK (
        warning_at IS NULL
        OR (
            warning_at > '-Infinity'::double precision
            AND warning_at < 'Infinity'::double precision
        )
    ),
    CHECK (
        critical_at IS NULL
        OR (
            critical_at > '-Infinity'::double precision
            AND critical_at < 'Infinity'::double precision
        )
    ),
    CHECK (warning_at IS NULL OR critical_at IS NULL OR warning_at < critical_at),
    CHECK (
        CASE
            WHEN
                metric_path IN (
                    'health.cpu.usage_percent',
                    'health.gpu.usage_percent',
                    'health.gpu.memory_usage_percent',
                    'health.memory.usage_percent',
                    'health.storage.usage_percent'
                )
                THEN
                    (warning_at IS NULL OR (warning_at >= 0 AND warning_at <= 100))
                    AND (
                        critical_at IS NULL
                        OR (critical_at >= 0 AND critical_at <= 100)
                    )
            WHEN metric_path IN (
                'health.cpu.temperature_c',
                'health.gpu.temperature_c'
            ) THEN true
            WHEN
                metric_path IN (
                    'health.memory.used_mb',
                    'health.network.latency_ms',
                    'performance.fps_input',
                    'performance.fps_processed',
                    'performance.inference_latency_ms',
                    'performance.capture_latency_ms',
                    'performance.preprocess_latency_ms',
                    'performance.postprocess_latency_ms',
                    'performance.total_latency_ms'
                )
                THEN
                    (warning_at IS NULL OR warning_at >= 0)
                    AND (critical_at IS NULL OR critical_at >= 0)
            WHEN metric_path = 'health.memory.total_mb'
                THEN
                    (warning_at IS NULL OR warning_at > 0)
                    AND (critical_at IS NULL OR critical_at > 0)
            ELSE false
        END
    )
);
