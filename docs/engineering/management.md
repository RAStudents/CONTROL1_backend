# Management backend: users, memberships, companies and credentials

This document describes the migration, API behavior and operational handoff for the
tenant/vendor user management, company dashboard and credential delivery changes.

## Implementation map

- `migrations/0008_management.sql` — additive schema for accounts, memberships,
  support grants, companies, management idempotency, user history and the credential
  delivery outbox. Existing migrations `0001`–`0007` are unchanged.
- `src/domain/management.rs` and `src/domain/access.rs` — permission sets, dependency
  matrix, date/email/restriction helpers and legacy support-mode normalization.
- `src/infrastructure/queries/management.rs` — all SQL used by the management
  application layer.
- `src/application/management/` — transactional user, membership, grant, history and
  company operations.
- `src/transport/management.rs` — management routes, request extraction and flat error
  rendering.
- `tests/management_invariants.py` and `tests/management.py` — concurrency, invariant,
  outbox, replay, dashboard and pagination regressions.
- `docs/engineering/audit.md` — company audit publication consumer for the
  `audit_events` rows written by management actions.

## Schema decisions

`accounts` gains `admin_note`, `created_at`, `last_login_at` and dedicated restriction
snapshot columns (`restriction_type`, `restriction_reason`, `restricted_at`,
`restriction_until_at`, `support_contact`). The existing `frozen` flag remains the source
of truth for access blocking; restriction columns preserve the reason/terms for the
`ACCOUNT_FROZEN` error and user details. Existing rows keep their passwords and sessions.
Successful password login updates `last_login_at`.

`companies` gains `max_employees` (not null, default `1`) and nullable `expires_at`
(local inclusive calendar date in the company `business_timezone`). The restriction
check constraint is expanded with `SECURITY_COMPROMISE` and `OTHER`. Account freeze
rejects company-only restriction types (`MAINTENANCE`, `BILLING_DEBT`), while company
freeze accepts all six values.

`memberships` gains `full_name`, `position`, `manual_state` (`ACTIVE`/`SUSPENDED`),
nullable `expires_at` and timestamps. Existing role/permission rows continue to work:
effective direct permissions are the union of `memberships.permissions` and the
referenced `tenant_roles.permissions`. Mutations that replace `tenant_permissions`
clear the legacy `role` membership column so explicit permission lists remain exact.

`support_grants` allows nullable `expires_at`, nullable `ticket_reference` and stores
`support_permissions` (defaulting legacy rows to all three support permissions). The
old `(company_id, user_id)` uniqueness constraint is removed because a pair may keep
revoked or expired history and receive a new active grant; only one *active* grant
(`revoked_at IS NULL` and `expires_at IS NULL OR expires_at > now`) is allowed and is
serialized by a transaction advisory lock per pair. Legacy fixture rows with
`mode = 'SUPPORT'` are accepted on reads and normalized to `ENGINEERING_SUPPORT`;
migration `0008` also rewrites existing legacy rows. Indefinite grants always return
both `"expires_at": null` and the explicit key `"remaining_ttl_sec": null`.

## Permission and compatibility decisions

`COMPANIES_MANAGE` is split into `COMPANIES_CREATE`, `COMPANIES_UPDATE` and
`COMPANIES_FREEZE`. Migration `0008` rewrites stored account arrays containing the old
value to the three replacements. The `create-account` CLI still accepts
`COMPANIES_MANAGE` as an input alias and expands it to the three rights, preserving
prior access for existing fixtures; no legacy permission value is returned on the
wire. `GlobalPermission` now contains only the five new values.

`GLOBAL_USERS_MANAGE` alone permits the company selector
(`GET /api/v1/vendor/companies`) and global user management routes, but does not set
`can_browse_all_companies`, does not grant dashboard access, and does not grant tenant
access through `VENDOR_GLOBAL`. `GET /api/v1/auth/context` still succeeds for such an
account with empty `member_companies`. Dashboard endpoints require one of
`COMPANIES_MONITOR`, `COMPANIES_CREATE`, `COMPANIES_UPDATE`, `COMPANIES_FREEZE`.

Tenant permission dependencies are validated on writes: `EVENTS_REVIEW` requires
`EVENTS_READ`; device writes require `DEVICES_READ`; `REPORTS_EXPORT` requires
`REPORTS_READ` and `EVENTS_READ`; `DICTIONARIES_MANAGE` requires `DICTIONARIES_READ`;
`USERS_MANAGE` requires `USERS_READ`. Global permission writes enforce anti-escalation:
an actor may add or remove only global permissions they possess, while unchanged target
permissions beyond the actor's set are preserved. Tenant membership edits similarly
check only newly added permissions against the actor's effective tenant permissions;
already granted target permissions and their prerequisite closure may be preserved.

## Invariants and concurrency

- Mutations for a company lock the company row before checking employee limits,
  last-admin counts or membership state. This serializes concurrent additions, removals,
  resends/renewals and transfers for that tenant; rejections roll back their
  transaction and leave no idempotency row or external side effect.
- Active employees are memberships with `manual_state = 'ACTIVE'` whose nullable
  `expires_at` is `null` or `>= today` in the company timezone (`expires_at` is
  inclusive). Adding an active membership, resuming a suspended active membership, or
  renewing/clearing expiry on an expired active membership checks `max_employees` and
  returns `409 EMPLOYEE_LIMIT_REACHED` when full. Editing metadata/permissions of an
  active or expired member, and transferring an existing membership (net zero), remain
  allowed at the limit. Company `PATCH` may lower `max_employees` to any value `>= 1`,
  including below the current active count.
- The last active indefinite administrator check counts memberships with
  `manual_state = 'ACTIVE'`, `expires_at IS NULL`, a non-frozen account, and
  `USERS_MANAGE` in either explicit permissions or the referenced role. Removing that
  permission, setting expiry, suspending or deleting the sole qualifying membership
  returns `409 STATE_CONFLICT`; a transfer moves the qualifying membership atomically
  and is allowed. Global admin changes are serialized with an advisory lock and preserve
  the last active non-frozen global administrator.
- Self-modification rules are explicit: tenants cannot patch permissions/expiry, suspend
  or delete their own membership; global users cannot remove `GLOBAL_USERS_MANAGE` from
  themselves; neither employee nor company global freeze may target the caller's own
  account.
- Account freeze sets the restriction snapshot, revokes all non-revoked sessions
  transactionally (invalidating refresh tokens and access sessions) and blocks all
  origins through the existing account check. Existing membership metadata/state can
  still be managed while the target is frozen; adding a membership, transferring
  *to* a frozen target and resending credentials fail with `ACCOUNT_FROZEN` and include
  the restriction object where applicable.
- Membership effective expiry is evaluated per company timezone. On `PATCH`, an
  unchanged already-expired date is accepted (including with metadata/permission edits),
  while any changed date earlier than today in the company timezone is rejected with
  `422 VALIDATION_ERROR`. Suspended membership transfer is rejected with
  `409 STATE_CONFLICT` before any target-side change.
- Company `PATCH` preserves an unchanged expired date; a changed date must be `>= today`
  in the effective timezone. Extending or clearing expiry on a `BILLING_DEBT` company
  clears that restriction in the same transaction. Company unfreeze rejects with
  `409 STATE_CONFLICT` when the company's expiry date has already passed.

## HTTP contract decisions

- New management and core access routes render flat snake_case errors:
  `{"error": "<CODE>", "error_code": "<CODE>", "message": "...",
  "invalid_fields": [...], "restriction": {...}}`, where `invalid_fields` is always an
  array and `restriction` is included when available (for example `ACCOUNT_FROZEN` and
  restricted-company errors). Legacy event, export and device-command routes retain their
  existing nested `{"error": {"code": ...}}` rendering.
- All `DELETE` endpoints return a true empty `204 No Content`. New `POST` mutation
  endpoints require a UUID `Idempotency-Key` and persist the response in
  `access_idempotency_keys` inside the mutation transaction (24-hour retention). A
  replay returns the stored status/body and `X-Idempotency-Replayed: true`; a different
  payload for the same key returns `422 IDEMPOTENCY_KEY_PAYLOAD_MISMATCH`; a held
  request lock returns `409 IDEMPOTENCY_REQUEST_IN_PROGRESS`. Authorization is checked
  with the caller's current session/account before a replay is returned. Because stored
  responses are written in the same transaction, failures never leave a completed
  idempotency record.
- List and history cursors are opaque HMAC tokens signed with `CURSOR_SECRET` and bound
  to key id, endpoint, requester user id, normalized filter set (or company/target for
  history), page limit and issue time (one-hour TTL). Invalid, tampered, expired or
  cross-filter/cross-user cursors return `422 INVALID_PAGINATION_CURSOR`. Vendor users
  sorting uses deterministic `user_id` tie-breakers with nulls last for
  `LAST_LOGIN_DESC`. History sorts by `occurred_at DESC, id DESC`.
- Credential outbox, user history and audit writes are all in the mutation transaction.
- CORS allows `DELETE` and the `Cache-Control` request/exposed headers alongside the
  existing allowlist.
- `GET /api/v1/vendor/companies/dashboard` hashes the stable company card list (not
  `server_time`) into its `ETag`; `If-None-Match` returns `304 Not Modified` with an empty
  body, and mutations return the updated company card DTO directly. `restriction` uses
  the `AccessRestrictionDto` shape (`type`, `reason`, `restricted_at`, `until_at`,
  `support_contact`) across access, dashboard and errors. Support grant access checks
  filter the fixed support policy by the grant's stored `support_permissions` and expose
  the grant mode normalized from legacy `SUPPORT`.

## User history and company audit writes

`user_history_events` stores the snapshot fields needed by company and global user
history (`action`, actor id/email, company id/name, target id/email/name, summary and a
JSON object `changed_fields` whose values are safe strings). Management membership,
transfer, suspend/resume/delete, account create/update/freeze/unfreeze, credential
resend and support-grant actions append a row in the same transaction. Company-scoped
actions also insert into the existing `audit_events` table with actor/company/target
snapshots and the same safe `summary`/`changed_fields` in `details`; the company audit
trigger in `0011_audit.sql` publishes those rows through its existing trigger without
requiring management-specific schema changes. Secrets, password hashes, credential
values and tokens are never written to either history or audit details.

## Credential delivery outbox and external provider handoff

The backend intentionally does **not** send SMTP mail and does not store, log or return
plaintext generated credentials. Accounts created through the management API receive a
throwaway random secret run through the existing Argon2 hasher and immediately discarded,
so no login password is recoverable from the database or API response.

`credential_delivery_outbox` is a durable transactional queue:

| Column | Meaning |
| --- | --- |
| `id` | Outbox row UUID. |
| `user_id` | Account needing credential provisioning (FK cascade on account deletion). |
| `email` | Normalized recipient email snapshot at enqueue time. |
| `event_type` | `ACCOUNT_CREATED` or `CREDENTIALS_RESEND`. |
| `created_at` | Enqueue time (transaction clock). |
| `processed_at` | Null until the external consumer completes handoff. |
| `attempts` | Consumer-maintained retry counter, default `0`, non-negative check. |

Behavior:

- Account creation in company creation, tenant/global membership creation and global
  user creation enqueues exactly one `ACCOUNT_CREATED` row inside the same transaction
  that creates the account. A partial unique index on `(user_id)` where
  `event_type = 'ACCOUNT_CREATED'` enforces at-most-once creation delivery. Attaching an
  existing account or transferring to an existing account does not enqueue a creation
  event; transferring to a newly created target account does.
- `POST /api/v1/vendor/users/{user_id}/resend-credentials` is allowed only when
  `last_login_at IS NULL` and the account is not frozen. It enqueues
  `CREDENTIALS_RESEND` transactionally after checking that no prior
  `CREDENTIALS_RESEND` row for that user was created within the last 60 seconds; within
  the cooldown it returns `429 RATE_LIMITED`. Creation events are not counted against
  the first resend cooldown.
- Idempotency replay of a creation or resend returns the stored response before any
  enqueue logic, so retries cannot duplicate outbox rows. The credential outbox is
  independent of API responses and never appears in user DTOs.
- No credential, password, one-time token or secret is stored in the outbox. The table
  contains only routing metadata and delivery lifecycle state.

### Consumer contract

An external mail/provisioning service is the sole consumer and is responsible for
delivering access instructions and provisioning the account's real password through an
approved one-time setup/reset flow (outside this backend). The consumer should:

1. Poll/claim pending rows, for example using `SELECT ... FROM
   credential_delivery_outbox WHERE processed_at IS NULL ORDER BY created_at, id LIMIT
   :batch FOR UPDATE SKIP LOCKED` inside a short transaction, or an equivalent queue
   worker with row locking. `attempts` and `processed_at` are the lifecycle fields owned
   by the consumer; leave `processed_at` null on failure so the row remains retryable.
2. Read `event_type`, `user_id` and `email` from the claimed row. Do not log secrets or
   credential material; the row contains none.
3. Provision/send through the provider's outbound path. New passwords must never be
   stored in plaintext, logged, returned by the backend API, or written back into this
   table. The preferred handoff is an external one-time password setup/reset link tied
   to `email`/`user_id` rather than transmitting a generated password.
4. After successful handoff, set `processed_at = clock_timestamp()` (and optionally
   increment `attempts` on each attempt) and commit. If provisioning fails, increment
   `attempts`, leave `processed_at` null, and retry with provider backoff.

The backend never exposes outbox rows through HTTP and never performs SMTP, so the
external provider is the only party that sends credentials to recipients.
