# Company audit backend

Implementation of the company audit contract in
[`docs/BACKEND_API_COMPANY_AUDIT.md`](../BACKEND_API_COMPANY_AUDIT.md).

## Storage and publication

`migrations/0011_audit.sql` adds:

- `company_audit_counters` — one `last_publication` counter per company.
- `company_audit_events` — the published, immutable audit projection with
  `event_id = 'audit_' || audit_events.id`, per-company `publication_number`,
  action metadata, actor/target snapshots, linked device snapshots and internal
  details.
- `company_audit_catalog_revisions` / `company_audit_catalog_items` — 15-minute
  participant catalog snapshots used by paginated filter searches.

An `AFTER INSERT` trigger on the existing `audit_events` table publishes every
new record inside the inserting transaction. Publication locks the company's
counter row, so numbers are assigned in commit order even for concurrent writers.
The migration also provides an idempotent backfill: pre-existing `audit_events`
rows receive stable IDs and publication numbers once, and re-running the
backfill does not change them.

At publication time the trigger snapshots actor and target names from the
current memberships/accounts/devices, resolves `details.target_user_id` to an
employee, `details.device_id` to a device, and resolves incident actions
(`details.event_id`) through `events(company_id, id)` to the incident's device.
Device inserts/updates/deletes made with a transactional
`control.audit_actor` setting capture `DEVICE_ENROLLED`,
`DEVICE_SETTINGS_CHANGED` and `DEVICE_DECOMMISSIONED`. Device updates inspect
`external_id` through JSON so settings-only external identifier changes are
captured even when device migrations run in either order. The device management
and event configuration write paths set the actor setting before changing
devices. Event review records `INCIDENT_ACKNOWLEDGED` as well as
`EVENT_MARKED_ERRONEOUS`.

The action catalog and safe detail projection cover the real emitted actions
from company management as well: `MEMBERSHIP_CREATED`, `MEMBERSHIP_UPDATED`,
`MEMBERSHIP_SUSPENDED`, `MEMBERSHIP_RESUMED`, `MEMBERSHIP_TRANSFERRED`,
`MEMBERSHIP_DELETED`, `SUPPORT_GRANT_CREATED`, `SUPPORT_GRANT_UPDATED`,
`SUPPORT_GRANT_REVOKED` and the `COMPANY_CREATED`/`UPDATED`/`FROZEN`/`UNFROZEN`
company mutations. Their `changed_fields` objects are projected through the same
field whitelist, where stored `"null"` markers for nullable fields become
explicit JSON `null` values.

## Read API

Routes under `/api/v1/companies/{company_id}/audit` are wired in
`src/transport/audit.rs`; HTTP parsing and response rules live in
`src/application/audit.rs` and `src/domain/audit.rs`, while every SQL statement
is in `src/infrastructure/queries/audit.rs`. Every request rechecks the bearer
session and effective `AUDIT_READ`.

- `GET /events` parses required `from` (inclusive) and `to_exclusive`
  (exclusive), repeatable filters, `limit` 1..100 and an HMAC cursor. The first
  page fixes `boundary_publication` from the company counter; all pages of the
  cursor filter `publication_number <= boundary_publication`, so a late record
  with an older `occurred_at` is excluded. Ordering and keyset continuation use
  `occurred_at DESC, event_id DESC`. The cursor is signed with the existing
  cursor key and bound to endpoint, company, current user, normalized filter
  set/period and boundary.
- `GET /events/{event_id}` applies the same period/filters, ignores cursor and
  limit, and returns one uniform 404 for missing, foreign or filtered records.
- `GET /filter-options` returns the static action catalog for `kind=actions`.
  Employee/device first pages materialize a catalog revision containing current
  members/devices plus participants referenced by published audit records.
  Searches and keyset pagination read only that revision (`label_norm, id`), so
  renames do not alter an in-flight search while a fresh search sees the new
  name. Cursors are HMAC-bound to company, user, kind, normalized search and
  revision, and expire with the 15-minute revision.

Responses and errors from audit routes use a flat `{"error": "...",
"error_code": "...", "message": "..."}` body and always return
`Cache-Control: no-store` with JSON content type. No ETag/304 path is used.
CORS preflight accepts `Authorization` and `Cache-Control` headers.

## Safe detail projection

Raw `audit_events.details` is never returned. `domain::audit::safe_changes`
projects only whitelisted change fields, preserving the distinction between a
missing `before`/`after` key (unknown/not provided) and an explicit JSON `null`
(not set). Sensitive fields (password, secret, token, hash, credentials and
similar markers) become `{"label": ..., "values_redacted": true}` without
values and are omitted from nested objects. Titles and full safe text are
generated from static action definitions and snapshotted participant names.
Historical participant names come from publication snapshots; current catalog
labels come from the latest membership/device state at revision creation.

## Verification

`tests/audit_acceptance.py` runs the unchanged supplied
`tests/check_company_audit.py` plus scenarios for flat errors and headers,
whitelisted/redacted changes, acknowledgement and device triggers, publication
boundaries and same-timestamp tie-breaking, catalog rename stability, lookup
cursor expiry and idempotent backfill.
