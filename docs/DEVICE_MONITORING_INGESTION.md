# Device monitoring history and database inputs

This document describes the read API and the trusted database inputs that feed
`GET /api/v1/companies/{company_id}/devices/{device_id}/monitoring` (see the
contract in `DEVICE_MONITORING_BACKEND.md`, `scheme/event.json` and
`scheme/telemetry.json`).

All reads require a valid bearer session, the existing tenant access check and
effective `DEVICES_READ`, and are scoped to `(company_id, device_id)`. Errors on
the monitoring endpoint use the flat monitoring envelope:

```json
{
  "error": "VALIDATION_ERROR",
  "error_code": "VALIDATION_ERROR",
  "message": "Request validation failed",
  "invalid_fields": ["window_minutes"]
}
```

`restriction` is included when the access layer or company restriction supplies
it. Existing event APIs keep their existing error shape.

## GET device history

`GET /api/v1/companies/{company_id}/devices/{device_id}/monitoring?window_minutes=60`

* `window_minutes` is an integer in `1..=10080`, default `1440`. The upper bound
  is fixed once per request from the server clock; the interval is inclusive.
* Returns at most 720 telemetry readings (`captured_at DESC`, stable secondary
  key telemetry `id DESC`) and 100 events (`occurred_at DESC`, then event `id`
  `ASC`). Each stream independently sets `truncated` when older rows remain in
  the requested interval.
* Unknown devices or devices from another company return `404
  RESOURCE_NOT_FOUND`.
* Response timestamps are RFC 3339 UTC with a `Z` suffix and the response uses
  `Cache-Control: private, no-store`.
* Only whitelisted technical metrics are projected. Event media, payloads,
  detections and arbitrary keys are never returned by this endpoint.

## Event ingestion optional technical fields

`POST /api/v1/companies/{company_id}/events/ingest` retains its existing flat
request/response contract and idempotency hashes for requests that omit the new
optional fields. Each event may additionally provide:

* `code` (or alias `event_code`) — machine-readable event code, 1..=128 chars.
  When omitted the monitoring projection falls back to `event_type_id`.
* `device_snapshot` — optional object with `captured_at` and the health groups
  (`cpu`, `gpu`, `memory`, `storage`, `network`) from `scheme/event.json`.
* `performance` — optional processing metrics from `scheme/event.json`.

These fields are validated against the schema whitelist/ranges on ingestion.
Migration `0010_monitoring.sql` also adds `events.event_code`,
`events.device_snapshot` and `events.performance` with database check
constraints for directly inserted technical snapshots/performance.

## Telemetry database input

`telemetry` is populated directly by trusted external ingestion producers, in
the same trusted-database-input style as the statistics input tables. There is
no public HTTP write endpoint for telemetry.

```sql
INSERT INTO telemetry (company_id, device_id, captured_at, health, performance)
VALUES (
    $1,
    $2,
    $3,
    '{"storage":{"usage_percent":88.4},"cpu":{"usage_percent":74.2,"temperature_c":62.6}}'::jsonb,
    '{"fps_input":30,"fps_processed":28.7,"inference_latency_ms":42.3}'::jsonb
);
```

* `captured_at` and `health` are required; `performance` is optional/SQL NULL.
* Database check constraints enforce the schema whitelist and ranges:
  usage/memory percentages in `0..=100`, `used_mb >= 0` integer, `total_mb > 0`
  integer, latencies/FPS `>= 0`, finite temperatures. Unknown groups, metric
  keys, media or payload keys are rejected on insert/update.
* `health` and `performance` store only validated technical projections. `0` is
  a measured value and `null`/omitted is unavailable; no arbitrary payload is
  stored or exposed.
* The history index is `(company_id, device_id, captured_at DESC, id DESC)`.

## Device thresholds database input

`device_thresholds` is also populated directly by trusted external producers;
there is no public HTTP write endpoint in this scope. Rows hold one threshold
rule per device metric path:

```sql
INSERT INTO device_thresholds (
    company_id, device_id, metric_path, warning_at, critical_at
)
VALUES
    ($1, $2, 'health.storage.usage_percent', 75, 85),
    ($1, $2, 'health.cpu.temperature_c', 75, NULL);
```

* `warning_at` and `critical_at` are optional finite numbers in metric units.
  When both are present the database requires `warning_at < critical_at`.
* Database constraints allow only the metric paths in the table below (upper
  thresholds only; `health.network.rssi_dbm` is intentionally excluded) and
  validate each threshold against that metric's schema range.
* The monitoring response returns the current effective map; no rows yields
  `{}`. Changes take effect on the next request.

| Path | Range |
| --- | --- |
| `health.cpu.usage_percent` | `0..=100` |
| `health.cpu.temperature_c` | finite number |
| `health.gpu.usage_percent` | `0..=100` |
| `health.gpu.temperature_c` | finite number |
| `health.gpu.memory_usage_percent` | `0..=100` |
| `health.memory.usage_percent` | `0..=100` |
| `health.memory.used_mb` | integer `>= 0` |
| `health.memory.total_mb` | integer `> 0` |
| `health.storage.usage_percent` | `0..=100` |
| `health.network.rssi_dbm` | finite number (not thresholdable) |
| `health.network.latency_ms` | `>= 0` |
| `performance.fps_input` | `>= 0` |
| `performance.fps_processed` | `>= 0` |
| `performance.inference_latency_ms` | `>= 0` |
| `performance.capture_latency_ms` | `>= 0` |
| `performance.preprocess_latency_ms` | `>= 0` |
| `performance.postprocess_latency_ms` | `>= 0` |
| `performance.total_latency_ms` | `>= 0` |
