"""Focused management API regressions against the isolated Compose fixture.

Covers dashboard ETag/304, company and account freeze/unfreeze, user creation and
credential outbox replay/cooldown, membership transfer replay, suspend/resume,
history pagination, and vendor pagination/filter errors.
"""
import json
import uuid
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

import compose_smoke as t

RUN = uuid.uuid4().hex[:12]
PREFIX = f"mgmt-e2e-{RUN}"
COMPANIES = []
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
    request = Request(t.BASE + path, data=payload, headers=headers, method=method)
    try:
        response = urlopen(request, timeout=20)
    except HTTPError as error:
        response = error
    with response:
        raw = response.read()
        content_type = response.headers.get("Content-Type", "")
        body = json.loads(raw) if raw and "json" in content_type else raw
        return response.code, body, response.headers


def expect(result, statuses, label):
    status, body, headers = result
    allowed = (statuses,) if isinstance(statuses, int) else tuple(statuses)
    assert status in allowed, (label, status, allowed, body)
    return body, headers


def flat_error(result, statuses, codes, label):
    status, body, headers = result
    allowed_statuses = (statuses,) if isinstance(statuses, int) else tuple(statuses)
    allowed_codes = (codes,) if isinstance(codes, str) else tuple(codes)
    assert status in allowed_statuses, (label, status, allowed_statuses, body)
    assert isinstance(body, dict), (label, body)
    assert isinstance(body.get("error"), str) and body["error"], (label, body)
    assert body.get("error_code") == body["error"], (label, body)
    assert body["error"] in allowed_codes, (label, allowed_codes, body)
    assert isinstance(body.get("message"), str) and body["message"], (label, body)
    assert isinstance(body.get("invalid_fields"), list), (label, body)
    return body, headers


def expect_empty(result, status, label):
    body, headers = expect(result, status, label)
    assert body in (b"", "", None), (label, body)
    return headers


def num(value):
    return int(value)


def cleanup():
    company_ids = sorted(set(COMPANIES))
    if company_ids:
        ids = ",".join(f"'{value}'" for value in company_ids)
        t.sql(f"SET statement_timeout='30s';"
              f"DELETE FROM device_operations WHERE company_id IN ({ids});"
              f"DELETE FROM company_stream_counters WHERE company_id IN ({ids});"
              f"DELETE FROM companies WHERE id IN ({ids});")
    found = t.sql(f"SELECT id FROM accounts WHERE email LIKE '{PREFIX}%'")
    user_ids = set(t.ACCOUNTS) | {line for line in found.splitlines() if line}
    if user_ids:
        ids = ",".join(f"'{value}'" for value in sorted(user_ids))
        t.sql(f"SET statement_timeout='30s';"
              f"DELETE FROM user_history_events "
              f"WHERE actor_user_id IN ({ids}) OR target_user_id IN ({ids});"
              f"DELETE FROM accounts WHERE id IN ({ids});")


def create_company(manager_token, owner_email):
    body = {
        "name": f"Mgmt E2E {RUN}",
        "business_timezone": "Europe/Moscow",
        "max_employees": 10,
        "expires_at": None,
        "responsible_email": owner_email,
        "responsible_full_name": f"Owner {RUN}",
        "responsible_position": "Lead",
    }
    key = t.key()
    created, _ = expect(call("/api/v1/vendor/companies", method="POST", token=manager_token,
                             key=key, data=body), (200, 201), "create company")
    replay, headers = expect(call("/api/v1/vendor/companies", method="POST", token=manager_token,
                                  key=key, data=body), (200, 201), "replay company")
    assert replay == created and headers.get("X-Idempotency-Replayed") == "true"
    company_id = created["id"]
    COMPANIES.append(company_id)
    assert created["name"] == body["name"]
    assert created["status"] == "ACTIVE" and created["restriction"] is None
    assert created["business_timezone"] == "Europe/Moscow"
    assert created["max_employees"] == 10 and created["active_employees_count"] == 1
    assert created["expires_at"] is None and created["is_billing_expired"] is False
    assert created["devices_summary"] == {
        "error_count": 0, "warning_count": 0, "unknown_count": 0, "online_ok_count": 0,
    }
    owner_id = t.sql(f"SELECT id FROM accounts WHERE email='{owner_email}'")
    assert owner_id
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{owner_id}' AND event_type='ACCOUNT_CREATED'")) == 1
    return company_id, owner_id


def dashboard_and_company_mutations(manager_token, company_id):
    dashboard, headers = expect(call("/api/v1/vendor/companies/dashboard", token=manager_token),
                                200, "dashboard")
    etag = headers.get("ETag")
    assert etag and isinstance(dashboard.get("server_time"), str)
    listed = {item["id"]: item for item in dashboard["companies"]}
    assert company_id in listed
    card = listed[company_id]
    assert card["max_employees"] == 10 and card["status"] == "ACTIVE"
    assert card["active_employees_count"] == 1
    assert set(card["devices_summary"]) == {
        "error_count", "warning_count", "unknown_count", "online_ok_count",
    }
    not_modified, headers = expect(call("/api/v1/vendor/companies/dashboard", token=manager_token,
                                        extra={"If-None-Match": etag}), 304, "dashboard 304")
    assert not_modified in (b"", "", None) and headers.get("ETag") == etag

    updated_name = f"Mgmt E2E Updated {RUN}"
    updated, _ = expect(call(f"/api/v1/vendor/companies/{company_id}", method="PATCH",
                             token=manager_token,
                             data={"name": updated_name, "max_employees": 5,
                                   "expires_at": "2030-12-31"}), 200, "patch company")
    assert updated["name"] == updated_name and updated["max_employees"] == 5
    assert updated["expires_at"] == "2030-12-31"
    fresh, headers = expect(call("/api/v1/vendor/companies/dashboard", token=manager_token,
                                 extra={"If-None-Match": etag}), 200, "dashboard changed")
    assert headers.get("ETag") and headers.get("ETag") != etag
    fresh_card = {item["id"]: item for item in fresh["companies"]}[company_id]
    assert fresh_card["name"] == updated_name

    frozen, _ = expect(call(f"/api/v1/vendor/companies/{company_id}/freeze", method="POST",
                            token=manager_token,
                            data={"type": "MAINTENANCE", "reason": "Плановая проверка",
                                  "until_at": "2030-12-31T00:00:00Z",
                                  "support_contact": "support@example.test"}),
                       200, "freeze company")
    assert frozen["status"] == "RESTRICTED"
    restriction = frozen["restriction"]
    assert restriction["type"] == "MAINTENANCE"
    assert restriction["reason"] == "Плановая проверка"
    assert restriction["restricted_at"] and restriction["until_at"]
    assert restriction["support_contact"] == "support@example.test"
    active, _ = expect(call(f"/api/v1/vendor/companies/{company_id}/unfreeze", method="POST",
                            token=manager_token), 200, "unfreeze company")
    assert active["status"] == "ACTIVE" and active["restriction"] is None

    t.sql(f"UPDATE companies SET expires_at=(clock_timestamp() AT TIME ZONE "
          f"'Europe/Moscow')::date - 1 WHERE id='{company_id}'")
    flat_error(call(f"/api/v1/vendor/companies/{company_id}/unfreeze", method="POST",
                    token=manager_token), 409, "STATE_CONFLICT", "expired unfreeze")
    cleared, _ = expect(call(f"/api/v1/vendor/companies/{company_id}", method="PATCH",
                             token=manager_token,
                             data={"name": updated_name, "clear_expires_at": True}),
                        200, "clear company expiry")
    assert cleared["expires_at"] is None and cleared["status"] == "ACTIVE"


def create_pending_global_user(manager_token, email, admin_note, permissions=()):
    body = {"email": email, "admin_note": admin_note,
            "global_permissions": list(permissions), "initial_membership": None}
    key = t.key()
    created, _ = expect(call("/api/v1/vendor/users", method="POST", token=manager_token,
                             key=key, data=body), (200, 201), f"create user {email}")
    assert created["email"] == email and created["account_status"] == "ACTIVE"
    assert created["admin_note"] == admin_note and created["last_login_at"] is None
    assert created["restriction"] is None
    assert created["memberships"] == [] and created["support_grants"] == []
    assert "password" not in json.dumps(created, ensure_ascii=False).lower()
    user_id = created["user_id"]
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{user_id}' AND event_type='ACCOUNT_CREATED'")) == 1
    replay, headers = expect(call("/api/v1/vendor/users", method="POST", token=manager_token,
                                  key=key, data=body), (200, 201), "replay user creation")
    assert replay == created and headers.get("X-Idempotency-Replayed") == "true"
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{user_id}'")) == 1
    mismatch = {**body, "admin_note": f"{admin_note} changed"}
    flat_error(call("/api/v1/vendor/users", method="POST", token=manager_token, key=key,
                    data=mismatch), 422, "IDEMPOTENCY_KEY_PAYLOAD_MISMATCH",
               "user creation payload mismatch")
    return user_id, created


def credential_outbox_and_resend(manager_token):
    email = f"{PREFIX}-pending@example.test"
    pending_id, _ = create_pending_global_user(
        manager_token, email, "Pending credential", ["COMPANIES_MONITOR"])
    columns = t.sql("SELECT string_agg(column_name, ',') FROM information_schema.columns "
                    "WHERE table_name='credential_delivery_outbox'").lower()
    assert not any(word in columns for word in ("password", "secret", "token", "hash"))

    resend_path = f"/api/v1/vendor/users/{pending_id}/resend-credentials"
    resend_key = t.key()
    expect_empty(call(resend_path, method="POST", token=manager_token, key=resend_key), 204,
                 "resend credentials")
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{pending_id}' AND event_type='CREDENTIALS_RESEND'")) == 1
    replay_status, replay_body, replay_headers = call(resend_path, method="POST",
                                                       token=manager_token, key=resend_key)
    assert replay_status == 204 and replay_body in (b"", "", None)
    assert replay_headers.get("X-Idempotency-Replayed") == "true"
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{pending_id}' AND event_type='CREDENTIALS_RESEND'")) == 1
    flat_error(call(resend_path, method="POST", token=manager_token, key=t.key()),
               429, "RATE_LIMITED", "resend cooldown")

    frozen_email = f"{PREFIX}-frozen-resend@example.test"
    frozen_id, _ = create_pending_global_user(manager_token, frozen_email, "Freeze resend")
    expect(call(f"/api/v1/vendor/users/{frozen_id}/freeze", method="POST",
                token=manager_token,
                data={"type": "OTHER", "reason": "Проверка заморозки"}),
           200, "freeze resend target")
    error = flat_error(call(f"/api/v1/vendor/users/{frozen_id}/resend-credentials", method="POST",
                            token=manager_token, key=t.key()), 409, "ACCOUNT_FROZEN",
                       "resend frozen")
    assert error[0]["restriction"]["type"] == "OTHER"
    expect(call(f"/api/v1/vendor/users/{frozen_id}/unfreeze", method="POST",
                token=manager_token), 200, "unfreeze resend target")
    return pending_id


def memberships_and_history(manager_token, company_id, tenant_id, tenant_token, reader_id,
                            reader_token):
    create_path = f"/api/v1/vendor/users/{tenant_id}/memberships"
    body = {"company_id": company_id, "full_name": f"Tenant Admin {RUN}",
            "position": "Administrator", "expires_at": None,
            "tenant_permissions": ALL_TENANT}
    key = t.key()
    membership, _ = expect(call(create_path, method="POST", token=manager_token, key=key,
                                data=body), (200, 201), "vendor membership create")
    assert membership["company_id"] == company_id
    assert membership["company_name"].startswith("Mgmt E2E Updated ")
    assert membership["company_status"] == "ACTIVE"
    assert membership["manual_state"] == "ACTIVE" and membership["effective_state"] == "ACTIVE"
    assert membership["is_expired"] is False and membership["expires_at"] is None
    assert set(membership["tenant_permissions"]) == set(ALL_TENANT)
    replay, headers = expect(call(create_path, method="POST", token=manager_token, key=key,
                                  data=body), (200, 201), "vendor membership replay")
    assert replay == membership and headers.get("X-Idempotency-Replayed") == "true"
    assert num(t.sql(f"SELECT count(*) FROM memberships WHERE company_id='{company_id}' "
                     f"AND user_id='{tenant_id}'")) == 1

    reader_body = {"company_id": company_id, "full_name": "Reader No Audit",
                   "expires_at": None, "tenant_permissions": ["USERS_READ"]}
    expect(call(f"/api/v1/vendor/users/{reader_id}/memberships", method="POST",
                token=manager_token, key=t.key(), data=reader_body), (200, 201),
           "reader membership")

    users_path = f"/api/v1/companies/{company_id}/users"
    users, _ = expect(call(users_path, token=tenant_token), 200, "company users")
    assert users["company_id"] == company_id and users["business_timezone"] == "Europe/Moscow"
    assert users["max_employees"] == 5 and users["active_support_grants"] == []
    assert users["active_employees_count"] >= 3
    own = next(item for item in users["members"] if item["user_id"] == tenant_id)
    assert own["manual_state"] == "ACTIVE" and own["effective_state"] == "ACTIVE"
    assert "DIRECT_MEMBERSHIP" in own["active_origins"]
    assert own["permission_sources"]["USERS_MANAGE"] == ["DIRECT_MEMBERSHIP"]

    grant_path = f"/api/v1/vendor/users/{tenant_id}/support-grants"
    overlap_grant, _ = expect(call(
        grant_path, method="POST", token=manager_token, key=t.key(),
        data={"company_id": company_id, "mode": "ENGINEERING_SUPPORT",
              "support_permissions": ["DEVICE_DIAGNOSTICS"],
              "ticket_reference": f"SUP-OVERLAP-{RUN}",
              "allow_billing_override": False, "expires_at": None},
    ), (200, 201), "overlap support grant")
    overlap_access, _ = expect(call(f"/api/v1/companies/{company_id}/access",
                                    token=tenant_token), 200, "overlap access")
    assert overlap_access["permission_sources"]["EVENTS_READ"] == [
        "DIRECT_MEMBERSHIP", "SUPPORT_GRANT",
    ]
    assert overlap_access["permission_sources"]["DEVICE_DIAGNOSTICS"] == ["SUPPORT_GRANT"]
    assert {"DIRECT_MEMBERSHIP", "SUPPORT_GRANT"} <= set(overlap_access["active_origins"])
    expect_empty(call(f"{grant_path}/{overlap_grant['grant_id']}", method="DELETE",
                      token=manager_token), 204, "revoke overlap support grant")

    employee_email = f"{PREFIX}-emp@example.test"
    create_member = {"email": employee_email, "full_name": "Employee One",
                     "position": "Operator", "expires_at": None,
                     "tenant_permissions": ["EVENTS_READ", "DEVICES_READ"]}
    member_key = t.key()
    created, _ = expect(call(users_path, method="POST", token=tenant_token, key=member_key,
                             data=create_member), (200, 201), "create company member")
    assert created["outcome"] == "CREATED_NEW"
    employee = created["member"]
    assert employee["email"] == employee_email and employee["full_name"] == "Employee One"
    assert employee["position"] == "Operator"
    assert employee["manual_state"] == "ACTIVE" and employee["effective_state"] == "ACTIVE"
    assert set(employee["tenant_permissions"]) == {"EVENTS_READ", "DEVICES_READ"}
    employee_id = employee["user_id"]
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{employee_id}' AND event_type='ACCOUNT_CREATED'")) == 1
    replayed, headers = expect(call(users_path, method="POST", token=tenant_token,
                                    key=member_key, data=create_member), (200, 201),
                               "replay company member")
    assert replayed == created and headers.get("X-Idempotency-Replayed") == "true"
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{employee_id}'")) == 1
    flat_error(call(users_path, method="POST", token=tenant_token, key=t.key(),
                    data={**create_member, "email": f"{PREFIX}-bad-deps@example.test",
                          "tenant_permissions": ["EVENTS_REVIEW"]}),
               422, "VALIDATION_ERROR", "invalid tenant dependency")
    flat_error(call(users_path, method="POST", token=tenant_token, key=t.key(),
                    data=create_member), 409, "ALREADY_IN_COMPANY", "duplicate membership")
    flat_error(call(f"{users_path}/{tenant_id}", method="PATCH", token=tenant_token,
                    data={"tenant_permissions": ["EVENTS_READ"]}),
               403, "SELF_MODIFICATION_FORBIDDEN", "self permission patch")
    flat_error(call(f"{users_path}/{tenant_id}/suspend", method="POST", token=tenant_token),
               403, "SELF_MODIFICATION_FORBIDDEN", "self suspend")

    patched, _ = expect(call(f"{users_path}/{employee_id}", method="PATCH", token=tenant_token,
                             data={"full_name": "Employee One Updated", "position": "Senior",
                                   "tenant_permissions": ["EVENTS_READ"]}),
                        200, "patch employee")
    assert patched["full_name"] == "Employee One Updated" and patched["position"] == "Senior"
    assert set(patched["tenant_permissions"]) == {"EVENTS_READ"}

    suspended, _ = expect(call(f"{users_path}/{employee_id}/suspend", method="POST",
                               token=tenant_token), 200, "suspend employee")
    assert suspended["manual_state"] == "SUSPENDED"
    assert suspended["effective_state"] == "SUSPENDED"
    flat_error(call(f"{users_path}/{employee_id}/transfer-email", method="POST",
                    token=tenant_token, key=t.key(),
                    data={"target_email": f"{PREFIX}-suspended-target@example.test"}),
               409, "STATE_CONFLICT", "transfer suspended")
    assert t.sql(f"SELECT count(*) FROM memberships WHERE user_id='{employee_id}' "
                 f"AND company_id='{company_id}'") == "1"
    resumed, _ = expect(call(f"{users_path}/{employee_id}/resume", method="POST",
                             token=tenant_token), 200, "resume employee")
    assert resumed["manual_state"] == "ACTIVE" and resumed["effective_state"] == "ACTIVE"

    target_email = f"{PREFIX}-emp-new@example.test"
    transfer_key = t.key()
    transfer_body = {"target_email": target_email}
    transferred, _ = expect(call(f"{users_path}/{employee_id}/transfer-email", method="POST",
                                 token=tenant_token, key=transfer_key, data=transfer_body),
                            200, "transfer employee")
    assert transferred["email"] == target_email
    assert transferred["user_id"] != employee_id
    assert transferred["full_name"] == "Employee One Updated"
    assert transferred["position"] == "Senior"
    assert transferred["manual_state"] == "ACTIVE"
    assert set(transferred["tenant_permissions"]) == {"EVENTS_READ"}
    target_id = transferred["user_id"]
    assert num(t.sql(f"SELECT count(*) FROM memberships WHERE user_id='{employee_id}' "
                     f"AND company_id='{company_id}'")) == 0
    replay, headers = expect(call(f"{users_path}/{employee_id}/transfer-email", method="POST",
                                  token=tenant_token, key=transfer_key, data=transfer_body),
                             200, "replay transfer")
    assert replay == transferred and headers.get("X-Idempotency-Replayed") == "true"
    assert num(t.sql(f"SELECT count(*) FROM accounts WHERE email='{target_email}'")) == 1
    assert num(t.sql(f"SELECT count(*) FROM memberships WHERE user_id='{target_id}' "
                     f"AND company_id='{company_id}'")) == 1
    assert num(t.sql(f"SELECT count(*) FROM credential_delivery_outbox "
                     f"WHERE user_id='{target_id}' AND event_type='ACCOUNT_CREATED'")) == 1
    flat_error(call(f"{users_path}/{target_id}/transfer-email", method="POST",
                    token=tenant_token, key=t.key(), data={"target_email": target_email}),
               422, "VALIDATION_ERROR", "transfer to current email")

    page, _ = expect(call(f"{users_path}/{employee_id}/history?limit=1", token=tenant_token),
                     200, "employee history page 1")
    assert len(page["items"]) == 1 and page["has_more"] is True and page["next_cursor"]
    first_cursor = page["next_cursor"]
    item = page["items"][0]
    assert item["event_id"].startswith("hist_") and item["occurred_at"]
    assert item["actor_user_id"] == tenant_id and item["actor_email"]
    assert item["company_id"] == company_id
    assert item["company_name"].startswith("Mgmt E2E Updated ")
    assert item["target_user_id"] == employee_id and item["summary"]
    assert isinstance(item["changed_fields"], dict)
    assert all(isinstance(key, str) and isinstance(value, str)
               for key, value in item["changed_fields"].items())
    actions = {item["action"]}
    cursor = first_cursor
    while cursor:
        next_page, _ = expect(call(f"{users_path}/{employee_id}/history?"
                                   + urlencode({"limit": 1, "cursor": cursor}),
                                   token=tenant_token), 200, "employee history next page")
        assert len(next_page["items"]) <= 1
        for row in next_page["items"]:
            actions.add(row["action"])
        cursor = next_page["next_cursor"]
        if next_page["has_more"]:
            assert cursor
    assert {"MEMBERSHIP_CREATED", "MEMBERSHIP_UPDATED", "MEMBERSHIP_SUSPENDED",
            "MEMBERSHIP_RESUMED"} <= actions

    flat_error(call(f"{users_path}/{employee_id}/history?"
                    + urlencode({"limit": 1, "cursor": first_cursor + "tampered"}),
                    token=tenant_token), 422, "INVALID_PAGINATION_CURSOR",
               "tampered history cursor")
    flat_error(call(f"{users_path}/{target_id}/history?"
                    + urlencode({"limit": 1, "cursor": first_cursor}),
                    token=tenant_token), 422, "INVALID_PAGINATION_CURSOR",
               "cross-user history cursor")
    flat_error(call(f"{users_path}/{target_id}/history", token=reader_token),
               403, "PERMISSION_DENIED", "history without audit read")

    moved_page, _ = expect(call(f"{users_path}/{target_id}/history", token=tenant_token),
                           200, "target history")
    assert any(row["action"] == "MEMBERSHIP_TRANSFERRED"
               and row["target_user_id"] == target_id for row in moved_page["items"])
    vendor_history, _ = expect(call(f"/api/v1/vendor/users/{target_id}/history",
                                    token=manager_token), 200, "vendor history")
    assert any(row["action"] == "MEMBERSHIP_TRANSFERRED" for row in vendor_history["items"])
    flat_error(call(f"/api/v1/vendor/users/{uuid.uuid4()}/history", token=manager_token),
               404, "USER_NOT_FOUND", "missing user history")
    flat_error(call(f"/api/v1/vendor/users/{uuid.uuid4()}", token=manager_token),
               404, "USER_NOT_FOUND", "missing user detail")

    expect_empty(call(f"{users_path}/{target_id}", method="DELETE", token=tenant_token),
                 204, "delete company member")
    assert num(t.sql(f"SELECT count(*) FROM memberships WHERE user_id='{target_id}' "
                     f"AND company_id='{company_id}'")) == 0
    after_delete, _ = expect(call(f"{users_path}/{target_id}/history", token=tenant_token),
                             200, "deleted member history")
    assert any(row["action"] == "MEMBERSHIP_DELETED" for row in after_delete["items"])
    expect_empty(call(f"/api/v1/vendor/users/{reader_id}/memberships/{company_id}",
                      method="DELETE", token=manager_token), 204, "vendor delete membership")
    assert num(t.sql(f"SELECT count(*) FROM memberships WHERE user_id='{reader_id}' "
                     f"AND company_id='{company_id}'")) == 0


def vendor_users_pagination(manager_token, pending_id, target_id):
    all_emails = []
    cursor = None
    pages = 0
    while True:
        query = {"search": PREFIX, "sort": "EMAIL_ASC", "limit": 2,
                 "account_status": "ALL", "first_login": "ALL", "scope": "ALL"}
        if cursor:
            query["cursor"] = cursor
        page, _ = expect(call("/api/v1/vendor/users?" + urlencode(query), token=manager_token),
                         200, "vendor users page")
        pages += 1
        items = page["items"]
        assert len(items) <= 2
        for item in items:
            assert set(("user_id", "email", "account_status", "global_permissions",
                        "membership_count", "company_names_summary",
                        "has_active_support_grant")) <= set(item)
            all_emails.append(item["email"])
        if not page["has_more"]:
            assert page["next_cursor"] is None
            break
        assert page["next_cursor"]
        cursor = page["next_cursor"]
        assert pages <= 20
    expected_emails = [line for line in t.sql(
        f"SELECT email FROM accounts WHERE email LIKE '{PREFIX}%' ORDER BY email"
    ).splitlines() if line]
    assert len(all_emails) >= 2 and all_emails == expected_emails, (all_emails, expected_emails)
    assert len(all_emails) == len(set(all_emails)), all_emails

    page, _ = expect(call("/api/v1/vendor/users?" + urlencode({"search": PREFIX,
                                                               "sort": "EMAIL_ASC", "limit": 2}),
                          token=manager_token), 200, "filtered cursor source")
    first_cursor = page["next_cursor"]
    assert first_cursor
    flat_error(call("/api/v1/vendor/users?" + urlencode({"search": f"{PREFIX}-pending",
                                                         "limit": 2, "cursor": first_cursor}),
                    token=manager_token), 422, "INVALID_PAGINATION_CURSOR",
               "cursor filter mismatch")
    flat_error(call("/api/v1/vendor/users?" + urlencode({"limit": 2,
                                                         "cursor": first_cursor + "x"}),
                    token=manager_token), 422, "INVALID_PAGINATION_CURSOR",
               "tampered vendor cursor")
    for query in ({"sort": "BAD"}, {"limit": 0}, {"account_status": "BAD"},
                  {"first_login": "BAD"}, {"scope": "BAD"}):
        invalid = flat_error(call("/api/v1/vendor/users?" + urlencode(query), token=manager_token),
                             422, "VALIDATION_ERROR", f"invalid filter {query}")
        assert invalid[0]["invalid_fields"]

    target_email = t.sql(f"SELECT email FROM accounts WHERE id='{target_id}'")
    frozen_page, _ = expect(call("/api/v1/vendor/users?" + urlencode({
        "search": target_email, "account_status": "FROZEN", "limit": 50,
    }), token=manager_token), 200, "frozen filter")
    assert any(item["user_id"] == target_id and item["account_status"] == "FROZEN"
               for item in frozen_page["items"])
    pending_page, _ = expect(call("/api/v1/vendor/users?" + urlencode({
        "search": f"{PREFIX}-pending", "first_login": "PENDING", "scope": "GLOBAL_ADMIN",
        "limit": 50,
    }), token=manager_token), 200, "pending global admin filter")
    assert any(item["user_id"] == pending_id and item["last_login_at"] is None
               and "COMPANIES_MONITOR" in item["global_permissions"]
               for item in pending_page["items"])
    no_company, _ = expect(call("/api/v1/vendor/users?" + urlencode({
        "search": f"{PREFIX}-pending", "scope": "NO_COMPANIES", "limit": 50,
    }), token=manager_token), 200, "no companies filter")
    assert any(item["user_id"] == pending_id and item["membership_count"] == 0
               for item in no_company["items"])


def freeze_account(manager_token, manager_id):
    target_id, target_tokens = t.create_account()
    before, _ = expect(call("/api/v1/auth/context", token=target_tokens["access_token"]),
                       200, "target context before freeze")
    assert before["user_id"] == target_id

    flat_error(call(f"/api/v1/vendor/users/{manager_id}/freeze", method="POST",
                    token=manager_token,
                    data={"type": "ADMIN_BLOCKED", "reason": "self"}),
               403, "SELF_MODIFICATION_FORBIDDEN", "self freeze")
    frozen, _ = expect(call(f"/api/v1/vendor/users/{target_id}/freeze", method="POST",
                            token=manager_token,
                            data={"type": "SECURITY_COMPROMISE", "reason": "Компрометация токена",
                                  "until_at": "2030-12-10T00:00:00Z",
                                  "support_contact": "security@example.test"}),
                       200, "freeze account")
    assert frozen["account_status"] == "FROZEN"
    restriction = frozen["restriction"]
    assert restriction["type"] == "SECURITY_COMPROMISE"
    assert restriction["reason"] == "Компрометация токена"
    assert restriction["restricted_at"] and restriction["until_at"]
    assert restriction["support_contact"] == "security@example.test"
    assert frozen["last_login_at"] is not None

    denied = call("/api/v1/auth/context", token=target_tokens["access_token"])
    assert denied[0] in (401, 403), denied
    assert denied[1].get("error") in ("SESSION_REVOKED", "ACCOUNT_FROZEN"), denied
    refreshed = call("/api/auth/refresh", method="POST",
                     data={"refresh_token": target_tokens["refresh_token"]})
    assert refreshed[0] == 401 and refreshed[1].get("error") == "invalid_grant", refreshed
    detail, _ = expect(call(f"/api/v1/vendor/users/{target_id}", token=manager_token),
                       200, "frozen detail")
    assert detail["account_status"] == "FROZEN"
    assert detail["restriction"]["type"] == "SECURITY_COMPROMISE"
    return target_id, target_tokens


def unfreeze_account(manager_token, target_id, target_tokens):
    unfrozen, _ = expect(call(f"/api/v1/vendor/users/{target_id}/unfreeze", method="POST",
                              token=manager_token), 200, "unfreeze account")
    assert unfrozen["account_status"] == "ACTIVE" and unfrozen["restriction"] is None
    still_denied = call("/api/v1/auth/context", token=target_tokens["access_token"])
    assert still_denied[0] in (401, 403), still_denied
    flat_error(call(f"/api/v1/vendor/users/{target_id}/resend-credentials", method="POST",
                    token=manager_token, key=t.key()), 409, "STATE_CONFLICT",
               "resend after first login")
    invalid = flat_error(call(f"/api/v1/vendor/users/{target_id}/freeze", method="POST",
                              token=manager_token,
                              data={"type": "MAINTENANCE", "reason": "invalid type"}),
                         422, "VALIDATION_ERROR", "invalid account freeze type")
    assert "type" in invalid[0]["invalid_fields"]
    detail, _ = expect(call(f"/api/v1/vendor/users/{target_id}", token=manager_token),
                       200, "active detail after invalid freeze")
    assert detail["account_status"] == "ACTIVE" and detail["restriction"] is None


if __name__ == "__main__":
    try:
        manager_id, manager_tokens = t.create_account(
            "COMPANIES_MONITOR,COMPANIES_CREATE,COMPANIES_UPDATE,COMPANIES_FREEZE,"
            "GLOBAL_USERS_MANAGE"
        )
        manager_token = manager_tokens["access_token"]
        tenant_id, tenant_tokens = t.create_account()
        tenant_token = tenant_tokens["access_token"]
        reader_id, reader_tokens = t.create_account()
        reader_token = reader_tokens["access_token"]
        owner_email = f"{PREFIX}-owner@example.test"
        company_id, _owner_id = create_company(manager_token, owner_email)
        dashboard_and_company_mutations(manager_token, company_id)
        memberships_and_history(manager_token, company_id, tenant_id, tenant_token,
                                reader_id, reader_token)
        pending_id = credential_outbox_and_resend(manager_token)
        target_id, target_tokens = freeze_account(manager_token, manager_id)
        vendor_users_pagination(manager_token, pending_id, target_id)
        unfreeze_account(manager_token, target_id, target_tokens)

        # GLOBAL_USERS_MANAGE alone can use the selector but not dashboard/tenant.
        _global_only, global_tokens = t.create_account("GLOBAL_USERS_MANAGE")
        global_token = global_tokens["access_token"]
        selector, _ = expect(call("/api/v1/vendor/companies?" + urlencode({
            "status": "ALL", "sort": "NAME_ASC", "limit": 100,
        }), token=global_token), 200, "selector for global users manage")
        assert any(item["id"] == company_id for item in selector["items"])
        flat_error(call("/api/v1/vendor/companies/dashboard", token=global_token),
                   403, "PERMISSION_DENIED", "dashboard without dashboard permission")
        flat_error(call(f"/api/v1/companies/{company_id}/users", token=global_token),
                   403, ("COMPANY_ACCESS_DENIED", "PERMISSION_DENIED"),
                   "tenant users without membership")
        print("Management E2E passed: dashboard/ETag, outbox/resend, transfer replay, "
              "history, freeze/unfreeze, pagination and errors")
    finally:
        cleanup()
