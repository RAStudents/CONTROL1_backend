"""Company audit API acceptance against the running Compose services.

The supplied read-only checker is exercised unchanged, followed by focused scenarios
for publication boundaries, whitelisted changes, acknowledgement, device triggers
and catalog revision stability/expiry.
"""
import argparse
import importlib.util
import json
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import quote, urlencode

import compose_smoke as t

_SCRIPT = Path(__file__).resolve().parents[1] / "docs" / "check_company_audit.py"
_spec = importlib.util.spec_from_file_location("check_company_audit", _SCRIPT)
checker = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(checker)

COMPANY = str(uuid.uuid4())
FOREIGN = str(uuid.uuid4())
RENAME = str(uuid.uuid4())
START = "2026-12-10T19:00:00Z"
END = "2026-12-11T19:00:00Z"
AUDIT = f"/api/v1/companies/{COMPANY}/audit"
FOREIGN_AUDIT = f"/api/v1/companies/{FOREIGN}/audit"


def sql_text(value):
    return "'" + value.replace("'", "''") + "'"


def sql_json(value):
    return sql_text(json.dumps(value, ensure_ascii=False)) + "::jsonb"


def insert_audit(company, actor, action, details, occurred_at):
    output = t.sql(
        f"INSERT INTO audit_events(user_id,company_id,action,details,created_at) "
        f"VALUES ('{actor}','{company}',{sql_text(action)},{sql_json(details)},"
        f"'{occurred_at}'::timestamptz) RETURNING id"
    )
    for line in output.splitlines():
        line = line.strip()
        if line.isdigit():
            return line
    raise AssertionError(f"insert did not return a numeric audit id: {output!r}")


def event_id_of(audit_id):
    return f"audit_{audit_id}"


def get(path, token, query=(), expect=200):
    suffix = "?" + urlencode(query) if query else ""
    return t.request(path + suffix, token=token, expect=expect)


def assert_flat_error(body, code=None):
    assert isinstance(body.get("error"), str) and body["error"], body
    assert body.get("error_code") == body["error"], body
    if code is not None:
        assert body["error"] == code, body


def setup():
    reader, reader_tokens = t.create_account()
    denied, denied_tokens = t.create_account()
    admin, admin_tokens = t.create_account()
    target, _ = t.create_account()
    other, _ = t.create_account()
    t.sql(
        f"INSERT INTO companies(id,name) VALUES "
        f"('{COMPANY}','Audit acceptance A'),"
        f"('{FOREIGN}','Audit acceptance B'),"
        f"('{RENAME}','Audit acceptance rename');"
    )
    t.sql(
        f"INSERT INTO memberships(user_id,company_id,permissions,full_name,position) VALUES "
        f"('{reader}','{COMPANY}',ARRAY['AUDIT_READ'],'Читатель Аудит','Аудитор'),"
        f"('{reader}','{FOREIGN}',ARRAY['AUDIT_READ'],'Читатель Б','Аудитор'),"
        f"('{denied}','{COMPANY}',ARRAY[]::text[],'Без Доступа',NULL),"
        f"('{admin}','{COMPANY}',ARRAY['AUDIT_READ','EVENTS_READ','EVENTS_REVIEW',"
        f"'DICTIONARIES_MANAGE'],'Иван Петров','Директор'),"
        f"('{target}','{COMPANY}',ARRAY['EVENTS_READ'],'Анна Смирнова','Цех № 1'),"
        f"('{other}','{COMPANY}',ARRAY['EVENTS_READ'],'Пётр Иванов','Цех № 2'),"
        f"('{reader}','{RENAME}',ARRAY['AUDIT_READ'],'Альфа','Первая'),"
        f"('{denied}','{RENAME}',ARRAY['AUDIT_READ'],'Бета','Вторая');"
    )
    t.sql(
        f"INSERT INTO locations(company_id,id,name) VALUES "
        f"('{COMPANY}','loc_a','Цех № 1'),('{COMPANY}','loc_b','Цех № 2');"
        f"INSERT INTO devices(company_id,id,name,location_id,health) VALUES "
        f"('{COMPANY}','camera-a','Камера А','loc_a','OK'),"
        f"('{COMPANY}','camera-b','Камера Б','loc_b','OK');"
    )
    t.sql(
        f"INSERT INTO events(company_id,id,created_sequence,event_type_id,category_code,"
        f"location_id,device_id,occurred_at,received_at,preview_url) VALUES "
        f"('{COMPANY}','incident-1',1,'helmet','safety','loc_a','camera-a',"
        f"'{START}'::timestamptz,'{START}'::timestamptz,'https://cdn.example.test/a.jpg');"
        f"INSERT INTO event_versions(company_id,event_id,event_version,classification_version,"
        f"acknowledgement_version,valid_from_sequence,status,is_erroneous) VALUES "
        f"('{COMPANY}','incident-1',1,1,1,1,'NEW',FALSE);"
        f"UPDATE company_stream_counters SET last_sequence=1 WHERE company_id='{COMPANY}';"
    )

    role_details = {
        "target_user_id": target,
        "changes": {
            "permissions": {"before": "Наблюдатель", "after": "Оператор"},
            "position": {"before": None, "after": "Цех № 1"},
            "expires_at": {"after": "2026-12-31"},
            "secret": {"values_redacted": True},
            "password": "top-secret-password",
        },
    }
    event = event_id_of(
        insert_audit(COMPANY, admin, "ROLE_CHANGED", role_details, "2026-12-11T09:32:07Z")
    )
    insert_audit(
        COMPANY,
        admin,
        "INCIDENT_ACKNOWLEDGED",
        {"event_id": "incident-1", "sequence": 2},
        "2026-12-11T08:00:00Z",
    )
    insert_audit(
        COMPANY,
        admin,
        "EMPLOYEE_CREATED",
        {
            "target_user_id": other,
            "before": {"role": None, "expires_at": None},
            "after": {"role": "Наблюдатель", "expires_at": "2026-12-31"},
        },
        "2026-12-11T10:00:00Z",
    )
    insert_audit(
        COMPANY,
        admin,
        "DEVICE_SETTINGS_CHANGED",
        {
            "device_id": "camera-b",
            "before": {"name": "Камера Б", "health": "OK"},
            "after": {"name": "Камера Б", "health": "WARNING"},
        },
        "2026-12-11T10:30:00Z",
    )
    foreign_event = event_id_of(
        insert_audit(
            FOREIGN,
            reader,
            "ROLE_CHANGED",
            {"target_user_id": reader, "role": {"before": "Наблюдатель", "after": "Оператор"}},
            "2026-12-11T09:45:00Z",
        )
    )
    return {
        "reader": reader,
        "reader_token": reader_tokens["access_token"],
        "denied_token": denied_tokens["access_token"],
        "admin": admin,
        "admin_token": admin_tokens["access_token"],
        "target": target,
        "other": other,
        "event": event,
        "foreign_event": foreign_event,
    }


def check_supplied_script(f):
    args = argparse.Namespace(
        base_url=t.BASE,
        company=COMPANY,
        foreign_company=FOREIGN,
        event=f["event"],
        foreign_event=f["foreign_event"],
        missing_event="audit_999999999",
        employee=f["target"],
        other_employee=f["other"],
        start=START,
        end=END,
        timeout=15.0,
    )
    checker.check(args, f["reader_token"], f["denied_token"])


def check_headers_and_changes(f):
    page, headers = t.request(
        AUDIT + "/events?" + urlencode({"from": START, "to_exclusive": END, "limit": 1}),
        token=f["reader_token"],
    )
    assert headers["Cache-Control"] == "no-store", headers.get("Cache-Control")
    assert page["has_any_events"] is True and len(page["items"]) == 1
    error, headers = t.request(
        AUDIT + "/events?" + urlencode({"from": END, "to_exclusive": START}),
        token=f["reader_token"],
        expect=422,
    )
    assert_flat_error(error, "VALIDATION_ERROR")
    assert headers["Cache-Control"] == "no-store"
    assert "invalid_fields" in error and error["invalid_fields"]

    denied, headers = t.request(
        AUDIT + "/events?" + urlencode({"from": START, "to_exclusive": END}),
        token=f["denied_token"],
        expect=403,
    )
    assert_flat_error(denied, "PERMISSION_DENIED")
    assert headers["Cache-Control"] == "no-store"

    catalog, _ = get(AUDIT + "/filter-options", f["reader_token"], query=[("kind", "actions")])
    catalog_codes = {
        choice["code"]
        for group in catalog["groups"]
        for choice in group["items"]
    }
    assert {
        "MEMBERSHIP_CREATED", "MEMBERSHIP_UPDATED", "MEMBERSHIP_SUSPENDED",
        "MEMBERSHIP_RESUMED", "MEMBERSHIP_TRANSFERRED", "MEMBERSHIP_DELETED",
        "SUPPORT_GRANT_CREATED", "SUPPORT_GRANT_UPDATED", "SUPPORT_GRANT_REVOKED",
        "COMPANY_CREATED", "COMPANY_UPDATED", "COMPANY_FROZEN", "COMPANY_UNFROZEN",
        "ROLE_CHANGED", "DEVICE_ENROLLED", "INCIDENT_ACKNOWLEDGED",
    } <= catalog_codes

    management_event = event_id_of(insert_audit(
        COMPANY,
        f["admin"],
        "MEMBERSHIP_UPDATED",
        {
            "target_user_id": f["other"],
            "target_name": "Пётр Иванов",
            "summary": "Изменено членство пользователя в компании",
            "changed_fields": {
                "position": "null",
                "tenant_permissions": "EVENTS_READ,EVENTS_REVIEW",
                "secret": "hidden-value",
            },
        },
        "2026-12-11T07:00:00Z",
    ))
    management_detail, _ = get(
        AUDIT + "/events/" + quote(management_event, safe=""),
        f["reader_token"],
        query=[("from", START), ("to_exclusive", END)],
    )
    assert management_detail["group"] == "Сотрудники и права"
    assert management_detail["title"]
    assert management_detail["target"]["name"] == "Пётр Иванов"
    assert "hidden-value" not in json.dumps(management_detail, ensure_ascii=False)
    management_changes = {change["label"]: change for change in management_detail["changes"]}
    assert management_changes["Подразделение"]["after"] is None
    assert management_changes["Набор прав"]["after"] == "EVENTS_READ,EVENTS_REVIEW"
    assert management_changes["Секрет доступа"]["values_redacted"] is True

    details, _ = get(
        AUDIT + "/events/" + quote(f["event"], safe=""),
        f["reader_token"],
        query=[("from", START), ("to_exclusive", END)],
    )
    assert details["target"]["id"] == f["target"]
    assert details["target"]["name"] == "Анна Смирнова"
    assert details["actor"]["name"] == "Иван Петров"
    assert "top-secret-password" not in json.dumps(details, ensure_ascii=False)
    changes = {change["label"]: change for change in details["changes"]}
    assert changes["Подразделение"]["before"] is None
    assert changes["Подразделение"]["after"] == "Цех № 1"
    assert "before" not in changes["Срок доступа"]
    assert changes["Срок доступа"]["after"] == "2026-12-31"
    assert changes["Секрет доступа"]["values_redacted"] is True
    assert "before" not in changes["Секрет доступа"]
    assert "after" not in changes["Секрет доступа"]
    assert "Пароль" in changes and changes["Пароль"]["values_redacted"] is True

    filtered, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[
            ("from", START),
            ("to_exclusive", END),
            ("employee_ids", f["target"]),
            ("action_codes", "ROLE_CHANGED"),
        ],
    )
    assert [item["event_id"] for item in filtered["items"]] == [f["event"]]
    incident, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[
            ("from", START),
            ("to_exclusive", END),
            ("device_ids", "camera-a"),
            ("action_codes", "INCIDENT_ACKNOWLEDGED"),
        ],
    )
    assert len(incident["items"]) == 1
    incident_detail, _ = get(
        AUDIT + "/events/" + quote(incident["items"][0]["event_id"], safe=""),
        f["reader_token"],
        query=[("from", START), ("to_exclusive", END), ("device_ids", "camera-a")],
    )
    assert incident_detail["target"]["type"] == "INCIDENT"
    assert incident_detail["target"]["id"] == "incident-1"


def check_acknowledgement_and_device_triggers(f):
    now = datetime.now(timezone.utc)
    from_time = (now - timedelta(minutes=5)).strftime("%Y-%m-%dT%H:%M:%SZ")
    to_time = (now + timedelta(hours=1)).strftime("%Y-%m-%dT%H:%M:%SZ")
    ack, _ = t.request(
        f"/api/v1/companies/{COMPANY}/events/incident-1/acknowledge",
        method="PUT",
        token=f["admin_token"],
    )
    assert ack["status"] == "ACKNOWLEDGED"
    page, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[
            ("from", from_time),
            ("to_exclusive", to_time),
            ("action_codes", "INCIDENT_ACKNOWLEDGED"),
            ("device_ids", "camera-a"),
            ("employee_ids", f["admin"]),
        ],
    )
    assert any(item["action_code"] == "INCIDENT_ACKNOWLEDGED" for item in page["items"])

    device_id = "camera-triggered"
    t.sql(
        f"BEGIN; SELECT set_config('control.audit_actor','{f['admin']}',true);"
        f"INSERT INTO devices(company_id,id,name,location_id,health) "
        f"VALUES ('{COMPANY}','{device_id}','Триггерное устройство','loc_a','OK'); COMMIT;"
    )
    has_external_id = t.sql(
        "SELECT count(*) FROM information_schema.columns "
        "WHERE table_name='devices' AND column_name='external_id'"
    ) == "1"
    if has_external_id:
        t.sql(
            f"BEGIN; SELECT set_config('control.audit_actor','{f['admin']}',true);"
            f"UPDATE devices SET external_id='trigger-ext' "
            f"WHERE company_id='{COMPANY}' AND id='{device_id}'; COMMIT;"
        )
    t.sql(
        f"BEGIN; SELECT set_config('control.audit_actor','{f['admin']}',true);"
        f"UPDATE devices SET name='Переименованное устройство' "
        f"WHERE company_id='{COMPANY}' AND id='{device_id}'; COMMIT;"
    )
    t.sql(
        f"BEGIN; SELECT set_config('control.audit_actor','{f['admin']}',true);"
        f"DELETE FROM devices WHERE company_id='{COMPANY}' AND id='{device_id}'; COMMIT;"
    )
    enrolled, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[
            ("from", from_time),
            ("to_exclusive", to_time),
            ("action_codes", "DEVICE_ENROLLED"),
            ("device_ids", device_id),
        ],
    )
    changed, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[
            ("from", from_time),
            ("to_exclusive", to_time),
            ("action_codes", "DEVICE_SETTINGS_CHANGED"),
            ("device_ids", device_id),
        ],
    )
    decommissioned, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[
            ("from", from_time),
            ("to_exclusive", to_time),
            ("action_codes", "DEVICE_DECOMMISSIONED"),
            ("device_ids", device_id),
        ],
    )
    assert len(enrolled["items"]) == 1
    assert len(changed["items"]) == 2 if has_external_id else len(changed["items"]) == 1
    assert len(decommissioned["items"]) == 1
    if has_external_id:
        external_seen = False
        for item in changed["items"]:
            detail, _ = get(
                AUDIT + "/events/" + quote(item["event_id"], safe=""),
                f["reader_token"],
                query=[
                    ("from", from_time),
                    ("to_exclusive", to_time),
                    ("device_ids", device_id),
                ],
            )
            labels = {change["label"]: change for change in detail["changes"]}
            if "Внешний ID" in labels:
                assert labels["Внешний ID"]["after"] == "trigger-ext"
                assert set(labels) == {"Внешний ID"}
                external_seen = True
        assert external_seen
    options, _ = get(
        f"/api/v1/companies/{COMPANY}/audit/filter-options",
        f["reader_token"],
        query=[("kind", "devices"), ("q", "переименованное")],
    )
    matched = [item for item in options["items"] if item["id"] == device_id]
    assert matched and matched[0]["status"] == "DECOMMISSIONED", matched


def check_publication_boundary(f):
    page, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[("from", START), ("to_exclusive", END), ("limit", 2)],
    )
    cursor = page["next_cursor"]
    assert cursor
    late_id = event_id_of(
        insert_audit(
            COMPANY,
            f["admin"],
            "EMPLOYEE_STATUS_CHANGED",
            {"target_user_id": f["other"], "status": {"before": "ACTIVE", "after": "SUSPENDED"}},
            "2026-12-10T19:00:00Z",
        )
    )
    continued, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[("from", START), ("to_exclusive", END), ("limit", 100), ("cursor", cursor)],
    )
    assert all(item["event_id"] != late_id for item in continued["items"])
    fresh, _ = get(
        AUDIT + "/events",
        f["reader_token"],
        query=[("from", START), ("to_exclusive", END), ("limit", 100)],
    )
    assert late_id in {item["event_id"] for item in fresh["items"]}

    same_time = "2026-12-11T09:32:07Z"
    first = event_id_of(
        insert_audit(COMPANY, f["admin"], "EMPLOYEE_STATUS_CHANGED",
                     {"target_user_id": f["other"], "status": "ACTIVE"}, same_time)
    )
    second = event_id_of(
        insert_audit(COMPANY, f["admin"], "EMPLOYEE_STATUS_CHANGED",
                     {"target_user_id": f["other"], "status": "SUSPENDED"}, same_time)
    )
    query = [("from", START), ("to_exclusive", END), ("limit", 1),
             ("action_codes", "EMPLOYEE_STATUS_CHANGED")]
    seen = []
    next_cursor = None
    while True:
        params = list(query)
        if next_cursor:
            params.append(("cursor", next_cursor))
        batch, _ = get(AUDIT + "/events", f["reader_token"], query=params)
        seen.extend(item["event_id"] for item in batch["items"])
        next_cursor = batch["next_cursor"]
        if not next_cursor:
            break
    assert len(seen) == len(set(seen))
    assert {first, second, late_id} <= set(seen)


def check_catalog_revisions(f):
    options, _ = get(
        f"/api/v1/companies/{RENAME}/audit/filter-options",
        f["reader_token"],
        query=[("kind", "employees"), ("limit", 1)],
    )
    assert len(options["items"]) == 1 and options["next_cursor"]
    assert options["items"][0]["label"] == "Альфа"
    cursor = options["next_cursor"]
    # Rename the second participant after the first page has materialized the revision.
    second_id = t.sql(
        f"SELECT user_id FROM memberships WHERE company_id='{RENAME}' "
        f"AND full_name='Бета'"
    )
    t.sql(
        f"UPDATE memberships SET full_name='Яблоко' WHERE company_id='{RENAME}' "
        f"AND user_id='{second_id}'"
    )
    continuation, _ = get(
        f"/api/v1/companies/{RENAME}/audit/filter-options",
        f["reader_token"],
        query=[("kind", "employees"), ("limit", 1), ("cursor", cursor)],
    )
    assert len(continuation["items"]) == 1
    assert continuation["items"][0]["id"] == second_id
    assert continuation["items"][0]["label"] == "Бета"
    fresh, _ = get(
        f"/api/v1/companies/{RENAME}/audit/filter-options",
        f["reader_token"],
        query=[("kind", "employees"), ("q", "  ЯБЛОКО ")],
    )
    assert [item["id"] for item in fresh["items"]] == [second_id]
    assert fresh["items"][0]["label"] == "Яблоко"

    expired_page, _ = get(
        f"/api/v1/companies/{RENAME}/audit/filter-options",
        f["reader_token"],
        query=[("kind", "employees"), ("limit", 1)],
    )
    expired_cursor = expired_page["next_cursor"]
    assert expired_cursor
    t.sql(
        f"UPDATE company_audit_catalog_revisions "
        f"SET created_at=clock_timestamp()-interval '16 minutes', "
        f"expires_at=clock_timestamp()-interval '1 minute' "
        f"WHERE company_id='{RENAME}' AND kind='employees'"
    )
    expired, headers = t.request(
        f"/api/v1/companies/{RENAME}/audit/filter-options?"
        + urlencode({"kind": "employees", "limit": 1, "cursor": expired_cursor}),
        token=f["reader_token"],
        expect=422,
    )
    assert_flat_error(expired, "INVALID_PAGINATION_CURSOR")
    assert headers["Cache-Control"] == "no-store"
    t.sql(
        f"UPDATE memberships SET full_name='Бета' WHERE company_id='{RENAME}' "
        f"AND user_id='{second_id}'"
    )


def check_cors_preflight(f):
    from urllib.error import HTTPError
    from urllib.request import Request, urlopen

    request = Request(
        t.BASE + AUDIT + "/events",
        method="OPTIONS",
        headers={
            "Origin": "https://web.example.test",
            "Access-Control-Request-Method": "GET",
            "Access-Control-Request-Headers": "authorization, cache-control",
        },
    )
    try:
        with urlopen(request, timeout=10) as response:
            status = response.code
            allowed = {value.strip().lower() for value in
                       response.headers.get("Access-Control-Allow-Headers", "").split(",")}
    except HTTPError as error:
        status = error.code
        allowed = set()
    assert status in (200, 204), status
    # With an empty allowlist the header is absent; only assert when configured.
    if allowed:
        assert "cache-control" in allowed and "authorization" in allowed


def run():
    f = setup()
    try:
        check_supplied_script(f)
        check_headers_and_changes(f)
        check_acknowledgement_and_device_triggers(f)
        check_publication_boundary(f)
        check_catalog_revisions(f)
        check_cors_preflight(f)
        before = t.sql(
            f"SELECT count(*)||':'||coalesce(max(publication_number),0) "
            f"FROM company_audit_events WHERE company_id='{COMPANY}'"
        )
        t.sql("SELECT company_audit_backfill()")
        after = t.sql(
            f"SELECT count(*)||':'||coalesce(max(publication_number),0) "
            f"FROM company_audit_events WHERE company_id='{COMPANY}'"
        )
        assert before == after
        print("Audit acceptance passed: publication, history, filters, details, catalogs, cursors")
    finally:
        companies = ",".join(f"'{value}'" for value in (COMPANY, FOREIGN, RENAME))
        t.sql(
            f"DELETE FROM device_operations WHERE company_id IN ({companies});"
            f"DELETE FROM company_stream_counters WHERE company_id IN ({companies});"
            f"DELETE FROM companies WHERE id IN ({companies});"
        )
        if t.ACCOUNTS:
            users = ",".join(f"'{value}'" for value in t.ACCOUNTS)
            t.sql(f"DELETE FROM accounts WHERE id IN ({users})")


if __name__ == "__main__":
    run()
