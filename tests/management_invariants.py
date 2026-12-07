"""Management API concurrency and boundary regressions against an isolated fixture.

Run against the Compose stack after migrations. Only disposable local records are used.
"""
import json
import uuid
from concurrent.futures import ThreadPoolExecutor
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import compose_smoke as t

RUN = uuid.uuid4().hex[:12]
PREFIX = f"mgmt-{RUN}"
ADMIN_CO, EMPLOYEE_CO, GRANT_CO, EXPIRED_CO = [str(uuid.uuid4()) for _ in range(4)]
COMPANIES = [ADMIN_CO, EMPLOYEE_CO, GRANT_CO, EXPIRED_CO]
ALL_TENANT = [
    "EVENTS_READ", "EVENTS_REVIEW", "DEVICES_READ", "DEVICES_CREATE", "DEVICES_UPDATE",
    "DEVICES_DELETE", "REPORTS_READ", "REPORTS_EXPORT", "DICTIONARIES_READ",
    "DICTIONARIES_MANAGE", "AUDIT_READ", "USERS_READ", "USERS_MANAGE",
]


def call(path, *, method="GET", data=None, token=None, key=None, extra=None):
    headers = dict(extra or {})
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if key:
        headers["Idempotency-Key"] = key
    payload = None
    if data is not None:
        headers["Content-Type"] = "application/json"
        payload = json.dumps(data).encode()
    attempt = Request(t.BASE + path, data=payload, headers=headers, method=method)
    try:
        response = urlopen(attempt, timeout=20)
    except HTTPError as err:
        response = err
    with response:
        raw = response.read()
        body = json.loads(raw) if raw and "json" in response.headers.get("Content-Type", "") else raw
        return response.code, body, response.headers


def code_of(body):
    if not isinstance(body, dict):
        return None
    if isinstance(body.get("error_code"), str):
        return body["error_code"]
    error = body.get("error")
    if isinstance(error, dict):
        return error.get("code")
    return error if isinstance(error, str) else None


def expect_ok(path, statuses, **kwargs):
    status, body, headers = call(path, **kwargs)
    allowed = (statuses,) if isinstance(statuses, int) else tuple(statuses)
    assert status in allowed, (path, status, allowed, body)
    return status, body, headers


def expect_error(path, statuses, codes, **kwargs):
    status, body, headers = call(path, **kwargs)
    allowed_statuses = (statuses,) if isinstance(statuses, int) else tuple(statuses)
    allowed_codes = (codes,) if isinstance(codes, str) else tuple(codes)
    assert status in allowed_statuses, (path, status, allowed_statuses, body)
    assert code_of(body) in allowed_codes, (path, status, allowed_codes, body)
    return status, body, headers


def retry_locked(results, operation):
    fresh = list(results)
    for _ in range(3):
        locked = [
            index for index, (status, body, _) in enumerate(fresh)
            if status == 423 and code_of(body) == "RESOURCE_LOCKED"
        ]
        if not locked:
            return fresh
        for index in locked:
            fresh[index] = operation(index)
    return fresh


def permanent_admin_count(company_id):
    return t.sql(f"""SELECT count(*)
      FROM memberships m JOIN accounts a ON a.id = m.user_id
      WHERE m.company_id = '{company_id}'
        AND m.manual_state = 'ACTIVE' AND m.expires_at IS NULL AND NOT a.frozen
        AND ('USERS_MANAGE' = ANY(m.permissions)
          OR EXISTS (SELECT 1 FROM tenant_roles r WHERE r.company_id = m.company_id
                     AND r.name = m.role AND 'USERS_MANAGE' = ANY(r.permissions)))""")


def cleanup():
    found = t.sql(f"SELECT id FROM companies WHERE name LIKE '%{RUN}%'")
    company_ids = set(COMPANIES) | {line for line in found.splitlines() if line}
    if company_ids:
        ids = ",".join(f"'{value}'" for value in sorted(company_ids))
        t.sql(f"SET statement_timeout='30s';"
              f"DELETE FROM device_operations WHERE company_id IN ({ids});"
              f"DELETE FROM company_stream_counters WHERE company_id IN ({ids});"
              f"DELETE FROM companies WHERE id IN ({ids});")
    found = t.sql(f"SELECT id FROM accounts WHERE email LIKE '{PREFIX}%'")
    user_ids = set(t.ACCOUNTS) | {line for line in found.splitlines() if line}
    if user_ids:
        ids = ",".join(f"'{value}'" for value in sorted(user_ids))
        t.sql(f"DELETE FROM user_history_events "
              f"WHERE actor_user_id IN ({ids}) OR target_user_id IN ({ids});"
              f"DELETE FROM accounts WHERE id IN ({ids});")


def run():
    tenant_id, tenant_tokens = t.create_account()
    manager_id, manager_tokens = t.create_account("GLOBAL_USERS_MANAGE,COMPANIES_CREATE")
    tenant_token = tenant_tokens["access_token"]
    manager_token = manager_tokens["access_token"]
    admin_a, admin_b, global_target = [str(uuid.uuid4()) for _ in range(3)]
    old_date = t.sql("SELECT ((clock_timestamp() AT TIME ZONE 'UTC')::date - 2)::text")
    older_date = t.sql("SELECT ((clock_timestamp() AT TIME ZONE 'UTC')::date - 3)::text")
    full_admin = "ARRAY[" + ",".join(f"'{value}'" for value in ALL_TENANT) + "]"

    t.sql(f"""
        INSERT INTO accounts (id, email, password_hash, global_permissions) VALUES
          ('{admin_a}', '{PREFIX}-admin-a@example.test', 'fixture-disabled', '{{}}'::text[]),
          ('{admin_b}', '{PREFIX}-admin-b@example.test', 'fixture-disabled', '{{}}'::text[]),
          ('{global_target}', '{PREFIX}-global-target@example.test', 'fixture-disabled',
           ARRAY['COMPANIES_FREEZE']);
        INSERT INTO companies (id, name, business_timezone, max_employees) VALUES
          ('{ADMIN_CO}', 'Mgmt Admin {RUN}', 'UTC', 10),
          ('{EMPLOYEE_CO}', 'Mgmt Employee {RUN}', 'UTC', 2),
          ('{GRANT_CO}', 'Mgmt Grant {RUN}', 'UTC', 10),
          ('{EXPIRED_CO}', 'Mgmt Expired {RUN}', 'UTC', 10);
        INSERT INTO memberships (user_id, company_id, permissions, full_name, manual_state, expires_at) VALUES
          ('{admin_a}', '{ADMIN_CO}', {full_admin}, 'Admin A', 'ACTIVE', NULL),
          ('{admin_b}', '{ADMIN_CO}', {full_admin}, 'Admin B', 'ACTIVE', NULL),
          ('{admin_b}', '{EXPIRED_CO}', ARRAY['USERS_READ', 'USERS_MANAGE'], 'Admin B', 'ACTIVE', NULL),
          ('{tenant_id}', '{EMPLOYEE_CO}', ARRAY['USERS_READ', 'USERS_MANAGE', 'EVENTS_READ'],
           'Tenant Admin', 'ACTIVE', NULL),
          ('{tenant_id}', '{EXPIRED_CO}', ARRAY['USERS_READ', 'USERS_MANAGE', 'EVENTS_READ'],
           'Expired Member', 'ACTIVE', '{old_date}');
    """)

    # Tenant-only management stays inside the tenant; global managers cannot exceed own perms.
    _, users, _ = expect_ok(f"/api/v1/companies/{EMPLOYEE_CO}/users", 200, token=tenant_token)
    assert users["company_id"] == EMPLOYEE_CO and users["business_timezone"] == "UTC"
    own = next(member for member in users["members"] if member["user_id"] == tenant_id)
    assert own["effective_state"] == "ACTIVE" and "USERS_MANAGE" in own["tenant_permissions"]
    expect_error(f"/api/v1/companies/{ADMIN_CO}/users", 403,
                 ("COMPANY_ACCESS_DENIED", "PERMISSION_DENIED"), token=tenant_token)
    expect_error("/api/v1/vendor/users", 403, "PERMISSION_DENIED", token=tenant_token)
    blocked_email = f"{PREFIX}-blocked-global@example.test"
    expect_error("/api/v1/vendor/users", 403, "PERMISSION_DENIED", method="POST",
                 token=tenant_token, key=t.key(),
                 data={"email": blocked_email, "global_permissions": [], "initial_membership": None})
    assert t.sql(f"SELECT count(*) FROM accounts WHERE email='{blocked_email}'") == "0"
    escalation_email = f"{PREFIX}-tenant-escalate@example.test"
    expect_error(f"/api/v1/companies/{EMPLOYEE_CO}/users", 403, "PRIVILEGE_ESCALATION",
                 method="POST", token=tenant_token, key=t.key(),
                 data={"email": escalation_email, "full_name": "Escalate",
                       "tenant_permissions": ["AUDIT_READ", "USERS_READ"]})
    assert t.sql(f"SELECT count(*) FROM accounts WHERE email='{escalation_email}'") == "0"

    global_escalation_email = f"{PREFIX}-global-escalate@example.test"
    expect_error("/api/v1/vendor/users", 403, "PRIVILEGE_ESCALATION", method="POST",
                 token=manager_token, key=t.key(),
                 data={"email": global_escalation_email, "admin_note": "blocked",
                       "global_permissions": ["COMPANIES_FREEZE"], "initial_membership": None})
    assert t.sql(f"SELECT count(*) FROM accounts WHERE email='{global_escalation_email}'") == "0"
    support_url = f"/api/v1/vendor/users/{tenant_id}/support-grants"
    expect_error(support_url, 403, ("PRIVILEGE_ESCALATION", "PERMISSION_DENIED"),
                 method="POST", token=manager_token, key=t.key(),
                 data={"company_id": GRANT_CO, "mode": "ENGINEERING_SUPPORT",
                       "support_permissions": ["DEVICE_DIAGNOSTICS"],
                       "ticket_reference": f"SUP-OVERRIDE-{RUN}",
                       "allow_billing_override": True, "expires_at": None})
    assert t.sql(f"SELECT count(*) FROM support_grants WHERE user_id='{tenant_id}' "
                 f"AND company_id='{GRANT_CO}'") == "0"
    patch_user = f"/api/v1/vendor/users/{global_target}"
    expect_error(patch_user, 403, "PRIVILEGE_ESCALATION", method="PATCH",
                 token=manager_token, data={"admin_note": "forbidden", "global_permissions": []})
    assert t.sql(f"SELECT (admin_note IS NULL AND 'COMPANIES_FREEZE' = ANY(global_permissions))::int "
                 f"FROM accounts WHERE id='{global_target}'") == "1"
    note = f"preserved {RUN}"
    _, patched, _ = expect_ok(patch_user, 200, method="PATCH", token=manager_token,
                              data={"admin_note": note})
    assert patched["user_id"] == global_target and patched["admin_note"] == note
    assert "COMPANIES_FREEZE" in patched["global_permissions"]

    # Two concurrent removals cannot delete both permanent admins.
    targets = [admin_a, admin_b]

    def remove_membership(index):
        return call(f"/api/v1/vendor/users/{targets[index]}/memberships/{ADMIN_CO}",
                    method="DELETE", token=manager_token)

    with ThreadPoolExecutor(2) as executor:
        removals = list(executor.map(remove_membership, range(2)))
    removals = retry_locked(removals, remove_membership)
    statuses = [result[0] for result in removals]
    assert sorted(statuses) == [204, 409], removals
    removed, conflict = statuses.index(204), statuses.index(409)
    assert removals[removed][1] in (b"", "", None)
    assert code_of(removals[conflict][1]) == "STATE_CONFLICT"
    assert t.sql(f"SELECT count(*) FROM memberships WHERE company_id='{ADMIN_CO}'") == "1"
    assert t.sql(f"SELECT count(*) FROM memberships WHERE company_id='{ADMIN_CO}' "
                 f"AND user_id='{targets[removed]}'") == "0"
    assert permanent_admin_count(ADMIN_CO) == "1"

    # Concurrent new employee additions cannot overshoot max_employees.
    emails = [f"{PREFIX}-limit-{index}@example.test" for index in range(2)]
    bodies = [{"email": email, "full_name": f"Limit {index} {RUN}",
               "tenant_permissions": ["EVENTS_READ"]} for index, email in enumerate(emails)]
    keys = [t.key(), t.key()]

    def add_member(index):
        return call(f"/api/v1/companies/{EMPLOYEE_CO}/users", method="POST",
                    data=bodies[index], token=tenant_token, key=keys[index])

    assert t.sql(f"SELECT count(*) FROM memberships WHERE company_id='{EMPLOYEE_CO}' "
                 f"AND manual_state='ACTIVE'") == "1"
    with ThreadPoolExecutor(2) as executor:
        additions = list(executor.map(add_member, range(2)))
    additions = retry_locked(additions, add_member)
    accepted = [index for index, result in enumerate(additions) if result[0] in (200, 201)]
    rejected = [index for index, result in enumerate(additions)
                if result[0] == 409 and code_of(result[1]) == "EMPLOYEE_LIMIT_REACHED"]
    assert len(accepted) == 1 and len(rejected) == 1, additions
    created_member = additions[accepted[0]][1]
    assert created_member["outcome"] == "CREATED_NEW"
    assert created_member["member"]["email"] == emails[accepted[0]]
    assert t.sql(f"SELECT count(*) FROM memberships WHERE company_id='{EMPLOYEE_CO}'") == "2"
    assert t.sql(f"SELECT count(*) FROM memberships m JOIN accounts a ON a.id = m.user_id "
                 f"WHERE m.company_id='{EMPLOYEE_CO}' AND a.email='{emails[rejected[0]]}'") == "0"
    assert t.sql(f"SELECT count(*) FROM memberships WHERE company_id='{EMPLOYEE_CO}' "
                 f"AND manual_state='ACTIVE' AND (expires_at IS NULL OR expires_at >= "
                 f"(clock_timestamp() AT TIME ZONE 'UTC')::date)") == "2"

    # Company creation replay is idempotent and enqueues exactly one credential delivery.
    company_name = f"Mgmt Created {RUN}"
    owner_email = f"{PREFIX}-owner@example.test"
    company_body = {"name": company_name, "business_timezone": "UTC", "max_employees": 5,
                    "expires_at": None, "responsible_email": owner_email,
                    "responsible_full_name": f"Owner {RUN}", "responsible_position": "Lead"}
    company_key = t.key()
    first_status, created, _ = expect_ok("/api/v1/vendor/companies", (200, 201),
                                         method="POST", token=manager_token,
                                         key=company_key, data=company_body)
    replay_status, replayed, replay_headers = expect_ok(
        "/api/v1/vendor/companies", (200, 201), method="POST", token=manager_token,
        key=company_key, data=company_body)
    assert replay_status == first_status and replayed == created
    assert replay_headers.get("X-Idempotency-Replayed") == "true"
    created_company = created["id"]
    assert created["name"] == company_name
    owner_id = t.sql(f"SELECT id FROM accounts WHERE email='{owner_email}'")
    assert owner_id and t.sql(f"SELECT count(*) FROM accounts WHERE email='{owner_email}'") == "1"
    assert t.sql(f"SELECT count(*) FROM companies WHERE name='{company_name}'") == "1"
    assert t.sql(f"SELECT count(*) FROM credential_delivery_outbox WHERE user_id='{owner_id}' "
                 f"AND event_type='ACCOUNT_CREATED'") == "1"
    assert t.sql(f"SELECT count(*) FROM credential_delivery_outbox WHERE user_id='{owner_id}'") == "1"
    assert t.sql(f"SELECT count(*) FROM memberships WHERE company_id='{created_company}'") == "1"
    assert t.sql(f"SELECT (user_id='{owner_id}' AND manual_state='ACTIVE' AND expires_at IS NULL "
                 f"AND cardinality(permissions)=13)::int FROM memberships "
                 f"WHERE company_id='{created_company}'") == "1"
    assert permanent_admin_count(created_company) == "1"

    # Concurrent duplicate support grants collapse to one active grant.
    grant_body = {"company_id": GRANT_CO, "mode": "ENGINEERING_SUPPORT",
                  "support_permissions": ["DEVICE_DIAGNOSTICS", "DEVICE_RESTART"],
                  "ticket_reference": f"SUP-{RUN}", "allow_billing_override": False,
                  "expires_at": None}
    grant_keys = [t.key(), t.key()]

    def create_grant(index):
        return call(support_url, method="POST", data=grant_body,
                    token=manager_token, key=grant_keys[index])

    with ThreadPoolExecutor(2) as executor:
        grants = list(executor.map(create_grant, range(2)))
    grants = retry_locked(grants, create_grant)
    accepted_grants = [result for result in grants if result[0] in (200, 201)]
    rejected_grants = [result for result in grants if result[0] == 409
                       and code_of(result[1]) == "SUPPORT_GRANT_ALREADY_EXISTS"]
    assert len(accepted_grants) == 1 and len(rejected_grants) == 1, grants
    first_grant = accepted_grants[0][1]
    grant1 = first_grant["grant_id"]
    assert first_grant["status"] == "ACTIVE" and first_grant["company_id"] == GRANT_CO
    assert first_grant["expires_at"] is None and "remaining_ttl_sec" in first_grant
    assert first_grant["remaining_ttl_sec"] is None
    assert first_grant["mode"] == "ENGINEERING_SUPPORT"
    assert set(first_grant["support_permissions"]) == {"DEVICE_DIAGNOSTICS", "DEVICE_RESTART"}
    assert t.sql(f"SELECT count(*) FROM support_grants WHERE user_id='{tenant_id}' "
                 f"AND company_id='{GRANT_CO}'") == "1"
    assert t.sql(f"SELECT count(*) FROM support_grants WHERE user_id='{tenant_id}' "
                 f"AND company_id='{GRANT_CO}' AND revoked_at IS NULL "
                 f"AND (expires_at IS NULL OR expires_at > clock_timestamp())") == "1"

    # Revoke, recreate, and ensure /access resolves the active replacement grant.
    access_url = f"/api/v1/companies/{GRANT_CO}/access"
    _, access1, _ = expect_ok(access_url, 200, token=tenant_token)
    active1 = access1["support_grant"]
    assert active1["grant_id"] == grant1 and active1["status"] == "ACTIVE"
    assert active1["expires_at"] is None and active1["remaining_ttl_sec"] is None
    assert "SUPPORT_GRANT" in access1["active_origins"]
    status, deleted, _ = expect_ok(f"{support_url}/{grant1}", 204,
                                   method="DELETE", token=manager_token)
    assert deleted in (b"", "", None)
    assert t.sql(f"SELECT (revoked_at IS NOT NULL)::int FROM support_grants "
                 f"WHERE grant_id='{grant1}'") == "1"
    status, revoked_access, _ = call(access_url, token=tenant_token)
    assert status == 403 and code_of(revoked_access) in (
        "SUPPORT_GRANT_REVOKED", "COMPANY_ACCESS_DENIED")
    recreate_body = {**grant_body, "support_permissions": ["DEVICE_DIAGNOSTICS", "TOKEN_ROTATE"],
                     "ticket_reference": f"SUP-{RUN}-2"}
    _, recreated, _ = expect_ok(support_url, (200, 201), method="POST",
                                token=manager_token, key=t.key(), data=recreate_body)
    grant2 = recreated["grant_id"]
    assert grant2 != grant1 and recreated["status"] == "ACTIVE"
    _, access2, _ = expect_ok(access_url, 200, token=tenant_token)
    active2 = access2["support_grant"]
    assert active2["grant_id"] == grant2 and active2["status"] == "ACTIVE"
    assert set(active2["support_permissions"]) == {"DEVICE_DIAGNOSTICS", "TOKEN_ROTATE"}
    assert set(access2["support_permissions"]) == {"DEVICE_DIAGNOSTICS", "TOKEN_ROTATE"}
    assert active2["expires_at"] is None and active2["remaining_ttl_sec"] is None
    assert t.sql(f"SELECT count(*) FROM support_grants WHERE user_id='{tenant_id}' "
                 f"AND company_id='{GRANT_CO}' AND revoked_at IS NULL "
                 f"AND (expires_at IS NULL OR expires_at > clock_timestamp())") == "1"
    assert t.sql(f"SELECT count(*) FROM support_grants WHERE user_id='{tenant_id}' "
                 f"AND company_id='{GRANT_CO}'") == "2"

    # An expired historical grant cannot be revived while an active replacement exists.
    expired_grant = str(uuid.uuid4())
    t.sql(f"""
        INSERT INTO support_grants (
            grant_id, company_id, user_id, mode, support_permissions, ticket_reference,
            allow_billing_override, granted_by_user_id, granted_at, expires_at, revoked_at
        ) VALUES (
            '{expired_grant}', '{GRANT_CO}', '{tenant_id}', 'ENGINEERING_SUPPORT',
            ARRAY['DEVICE_DIAGNOSTICS'], 'SUP-{RUN}-old', false, '{manager_id}',
            clock_timestamp() - interval '2 days', clock_timestamp() - interval '1 day', NULL
        )
    """)
    expect_error(f"{support_url}/{expired_grant}", 409, "SUPPORT_GRANT_ALREADY_EXISTS",
                 method="PATCH", token=manager_token, data={"clear_expires_at": True})
    assert t.sql(f"SELECT (revoked_at IS NULL AND expires_at IS NOT NULL "
                 f"AND expires_at <= clock_timestamp())::int FROM support_grants "
                 f"WHERE grant_id='{expired_grant}'") == "1"
    _, access3, _ = expect_ok(access_url, 200, token=tenant_token)
    assert access3["support_grant"]["grant_id"] == grant2

    # Explicit allow_billing_override=true remains forbidden without COMPANIES_FREEZE.
    t.sql(f"UPDATE support_grants SET allow_billing_override=true WHERE grant_id='{grant2}'")
    expect_error(f"{support_url}/{grant2}", 403, ("PRIVILEGE_ESCALATION", "PERMISSION_DENIED"),
                 method="PATCH", token=manager_token, data={"allow_billing_override": True})
    assert t.sql(f"SELECT (allow_billing_override AND revoked_at IS NULL)::int "
                 f"FROM support_grants WHERE grant_id='{grant2}'") == "1"

    # Expired membership remains editable with its unchanged date, but never grants access.
    t.sql(f"UPDATE companies SET expires_at="
          f"((clock_timestamp() AT TIME ZONE 'UTC')::date - 1) WHERE id='{EXPIRED_CO}'")
    expired_access_url = f"/api/v1/companies/{EXPIRED_CO}/access"
    status, expired_access, _ = call(expired_access_url, token=tenant_token)
    assert status == 403 and code_of(expired_access) in (
        "COMPANY_ACCESS_DENIED", "PERMISSION_DENIED")
    _, detail, _ = expect_ok(f"/api/v1/vendor/users/{tenant_id}", 200, token=manager_token)
    expired_member = next(m for m in detail["memberships"] if m["company_id"] == EXPIRED_CO)
    assert expired_member["is_expired"] is True
    assert expired_member["effective_state"] == "EXPIRED"
    assert expired_member["expires_at"] == old_date
    assert expired_member["manual_state"] == "ACTIVE"
    assert expired_member["company_status"] == "RESTRICTED"
    membership_url = f"/api/v1/vendor/users/{tenant_id}/memberships/{EXPIRED_CO}"
    edited_name = f"Expired Edited {RUN}"
    _, edited, _ = expect_ok(membership_url, 200, method="PATCH", token=manager_token,
                             data={"full_name": edited_name, "expires_at": old_date,
                                   "tenant_permissions": ["EVENTS_READ", "DEVICES_READ"]})
    assert edited["company_id"] == EXPIRED_CO and edited["full_name"] == edited_name
    assert edited["company_status"] == "RESTRICTED"
    assert edited["effective_state"] == "EXPIRED" and edited["is_expired"] is True
    assert edited["expires_at"] == old_date
    assert set(edited["tenant_permissions"]) == {"EVENTS_READ", "DEVICES_READ"}
    assert t.sql(f"SELECT (full_name='{edited_name}' AND expires_at='{old_date}'::date)::int "
                 f"FROM memberships WHERE user_id='{tenant_id}' "
                 f"AND company_id='{EXPIRED_CO}'") == "1"
    status, still_expired, _ = call(expired_access_url, token=tenant_token)
    assert status == 403 and code_of(still_expired) in (
        "COMPANY_ACCESS_DENIED", "PERMISSION_DENIED")
    expect_error(membership_url, 422, "VALIDATION_ERROR", method="PATCH",
                 token=manager_token, data={"full_name": "Rejected Edit",
                                            "expires_at": older_date})
    assert t.sql(f"SELECT (full_name='{edited_name}' AND expires_at='{old_date}'::date)::int "
                 f"FROM memberships WHERE user_id='{tenant_id}' "
                 f"AND company_id='{EXPIRED_CO}'") == "1"
    print("Management invariants passed: races, limits, idempotency, grants, expired edit, boundaries")


if __name__ == "__main__":
    try:
        run()
    finally:
        cleanup()
