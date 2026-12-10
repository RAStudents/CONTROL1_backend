"""End-to-end regression coverage for device monitoring history and DB input constraints."""
import json
import subprocess
import uuid
from datetime import datetime, timedelta, timezone
from urllib.parse import urlencode

import compose_smoke as t

COMPANY = str(uuid.uuid4())
OTHER = str(uuid.uuid4())
ROOT = f"/api/v1/companies/{COMPANY}"
EVENTS = ROOT + "/events"
DEVICE = ROOT + "/devices/camera"


def iso(value):
    return value.astimezone(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def parse_ts(value):
    assert isinstance(value, str) and value.endswith("Z"), value
    return datetime.fromisoformat(value.replace("Z", "+00:00"))


def flat_error(body, code, fields=None):
    assert body["error"] == body["error_code"] == code, body
    assert isinstance(body["message"], str) and body["message"], body
    assert isinstance(body["invalid_fields"], list), body
    if fields is not None:
        assert set(fields).issubset(set(body["invalid_fields"])), body


def assert_no_private_metrics(value):
    if isinstance(value, dict):
        for key in ("preview_url", "video_url", "payload", "secret", "media", "detections"):
            assert key not in value, (key, value)
        for item in value.values():
            assert_no_private_metrics(item)
    elif isinstance(value, list):
        for item in value:
            assert_no_private_metrics(item)


def sql_fails(statement):
    try:
        t.sql(statement)
    except subprocess.CalledProcessError:
        return
    raise AssertionError(f"SQL unexpectedly succeeded: {statement}")


def event(id_, occurred_at, **extra):
    value = {
        "id": id_,
        "event_type_id": "helmet",
        "category_code": "safety",
        "location_id": "workshop",
        "device_id": "camera",
        "occurred_at": iso(occurred_at),
        "preview_url": f"https://{t.CDN}/example.jpg",
    }
    value.update(extra)
    return value


def insert_telemetry(offset_seconds, health, performance=None, device="camera"):
    health_json = json.dumps(health, separators=(",", ":"))
    if performance is None:
        performance_sql = "NULL"
    else:
        performance_sql = (
            "'" + json.dumps(performance, separators=(",", ":")) + "'::jsonb"
        )
    t.sql(
        f"INSERT INTO telemetry(company_id,device_id,captured_at,health,performance) "
        f"VALUES ('{COMPANY}','{device}',clock_timestamp()-interval '{offset_seconds} seconds',"
        f"'{health_json}'::jsonb,{performance_sql})"
    )


def run():
    admin, admin_tokens = t.create_account()
    viewer, viewer_tokens = t.create_account()
    outsider, outsider_tokens = t.create_account()
    other_admin, other_tokens = t.create_account()
    admin_token, viewer_token = admin_tokens["access_token"], viewer_tokens["access_token"]
    outsider_token, other_token = outsider_tokens["access_token"], other_tokens["access_token"]

    t.sql(f"""
        INSERT INTO companies(id,name) VALUES
            ('{COMPANY}','Device monitoring {COMPANY}'),
            ('{OTHER}','Device monitoring other {OTHER}');
        INSERT INTO memberships(user_id,company_id,role) VALUES
            ('{admin}','{COMPANY}','ADMIN'),
            ('{viewer}','{COMPANY}','OBSERVER'),
            ('{other_admin}','{OTHER}','ADMIN');
        INSERT INTO memberships(user_id,company_id,permissions) VALUES
            ('{outsider}','{COMPANY}',ARRAY[]::text[]);
    """)
    configuration = {
        "event_types": [
            {"id": "person_detected", "name": "Person detected", "icon_key": "person"},
            {"id": "helmet", "name": "Helmet", "icon_key": "helmet"},
        ],
        "locations": [{"id": "workshop", "name": "Workshop"}],
        "devices": [{"id": "camera", "name": "Camera", "location_id": "workshop", "health": "OK"}],
        "categories": [{"id": "safety", "name": "Safety", "score": 100, "trend": "STABLE"}],
    }
    t.request(EVENTS + "/configuration", method="PUT", token=admin_token, data=configuration)
    other_configuration = dict(configuration)
    other_configuration["devices"] = [
        {"id": "camera-b", "name": "Other camera", "location_id": "workshop", "health": "OK"}
    ]
    t.request(
        f"/api/v1/companies/{OTHER}/events/configuration",
        method="PUT",
        token=other_token,
        data=other_configuration,
    )
    t.sql(
        f"INSERT INTO devices(company_id,id,name,location_id,health) "
        f"VALUES ('{COMPANY}','bulk','Bulk device','workshop','OK')"
    )

    # Empty device history, default window, cache headers and flat error validation.
    empty, headers = t.request(DEVICE + "/monitoring?window_minutes=60", token=viewer_token)
    assert empty["device_id"] == "camera"
    assert empty["telemetry"] == [] and empty["events"] == []
    assert empty["thresholds"] == {}
    assert empty["truncated"] == {"telemetry": False, "events": False}
    assert "private" in headers.get("Cache-Control", "").lower()
    assert "no-store" in headers.get("Cache-Control", "").lower()
    assert parse_ts(empty["range"]["to"]) - parse_ts(empty["range"]["from"]) == timedelta(minutes=60)

    default_range, _ = t.request(DEVICE + "/monitoring", token=admin_token)
    assert parse_ts(default_range["range"]["to"]) - parse_ts(
        default_range["range"]["from"]
    ) == timedelta(minutes=1440)
    t.request(DEVICE + "/monitoring?window_minutes=10080", token=admin_token)
    for value in ("0", "10081", "abc", "1.5", "-1"):
        body, _ = t.request(
            DEVICE + "/monitoring?" + urlencode({"window_minutes": value}),
            token=admin_token,
            expect=422,
        )
        flat_error(body, "VALIDATION_ERROR", ["window_minutes"])
    body, _ = t.request(
        DEVICE + "/monitoring?window_minutes=60&window_minutes=61",
        token=admin_token,
        expect=422,
    )
    flat_error(body, "VALIDATION_ERROR", ["window_minutes"])
    body, _ = t.request(
        DEVICE + "/monitoring?" + urlencode({"unexpected": "1"}), token=admin_token, expect=422
    )
    flat_error(body, "VALIDATION_ERROR", ["unexpected"])

    body, _ = t.request(DEVICE + "/monitoring", expect=401)
    flat_error(body, "AUTH_REQUIRED")
    body, _ = t.request(DEVICE + "/monitoring", token=outsider_token, expect=403)
    flat_error(body, "PERMISSION_DENIED")
    body, _ = t.request(
        f"{ROOT}/devices/camera-b/monitoring", token=admin_token, expect=404
    )
    flat_error(body, "RESOURCE_NOT_FOUND")
    body, _ = t.request(f"{ROOT}/devices/missing/monitoring", token=admin_token, expect=404)
    flat_error(body, "RESOURCE_NOT_FOUND")
    t.request(f"/api/v1/companies/{OTHER}/devices/camera-b/monitoring", token=other_token)

    # Event ingestion: optional code, snapshot and performance; old flat requests still replay.
    now = datetime.now(timezone.utc)
    event_one = event(
        "mon-event-1",
        now - timedelta(seconds=120),
        code="person_detected",
        device_snapshot={
            "captured_at": iso(now - timedelta(seconds=121)),
            "storage": {"usage_percent": 79.1},
            "cpu": {"usage_percent": 68},
        },
        performance={
            "fps_input": 30,
            "fps_processed": 28.1,
            "inference_latency_ms": 44.2,
        },
    )
    event_key = t.key()
    first_event, _ = t.request(
        EVENTS + "/ingest",
        method="POST",
        token=admin_token,
        key=event_key,
        data={"events": [event_one]},
        expect=201,
    )
    replayed_event, replay_headers = t.request(
        EVENTS + "/ingest",
        method="POST",
        token=admin_token,
        key=event_key,
        data={"events": [event_one]},
        expect=201,
    )
    assert replayed_event == first_event
    assert replay_headers["X-Idempotency-Replayed"] == "true"

    legacy_event = event("mon-event-legacy", now - timedelta(seconds=60))
    legacy_key = t.key()
    first_legacy, _ = t.request(
        EVENTS + "/ingest",
        method="POST",
        token=admin_token,
        key=legacy_key,
        data={"events": [legacy_event]},
        expect=201,
    )
    replayed_legacy, legacy_headers = t.request(
        EVENTS + "/ingest",
        method="POST",
        token=admin_token,
        key=legacy_key,
        data={"events": [legacy_event]},
        expect=201,
    )
    assert replayed_legacy == first_legacy
    assert legacy_headers["X-Idempotency-Replayed"] == "true"

    invalid_event = event(
        "mon-event-invalid",
        now,
        device_snapshot={
            "captured_at": iso(now),
            "storage": {"usage_percent": 101},
        },
    )
    invalid_body, _ = t.request(
        EVENTS + "/ingest",
        method="POST",
        token=admin_token,
        key=t.key(),
        data={"events": [invalid_event]},
        expect=422,
    )
    assert invalid_body["error"]["code"] == "VALIDATION_ERROR"

    # Trusted database inputs for telemetry and thresholds, followed by GET projection checks.
    insert_telemetry(
        95,
        {
            "storage": {"usage_percent": 88.4},
            "cpu": {"usage_percent": 74.2, "temperature_c": 62.6},
            "gpu": None,
            "memory": {"usage_percent": 70, "used_mb": 5734, "total_mb": 8192},
            "network": {"rssi_dbm": None, "latency_ms": 21.4},
        },
        performance={"fps_input": 30, "fps_processed": 28.7, "inference_latency_ms": 42.3},
    )
    insert_telemetry(
        80,
        {
            "storage": {"usage_percent": 0},
            "cpu": {"usage_percent": None, "temperature_c": None},
            "network": {"rssi_dbm": None, "latency_ms": 0},
        },
    )
    t.sql(f"""
        INSERT INTO device_thresholds(company_id,device_id,metric_path,warning_at,critical_at)
        VALUES
            ('{COMPANY}','camera','health.storage.usage_percent',75,85),
            ('{COMPANY}','camera','health.cpu.temperature_c',75,NULL),
            ('{COMPANY}','camera','performance.inference_latency_ms',60,120);
    """)

    history, _ = t.request(DEVICE + "/monitoring?window_minutes=60", token=viewer_token)
    assert len(history["events"]) == 2 and len(history["telemetry"]) == 2
    assert [item["event"]["id"] for item in history["events"]] == [
        "mon-event-legacy",
        "mon-event-1",
    ]
    assert history["thresholds"] == {
        "health.storage.usage_percent": {"warning_at": 75, "critical_at": 85},
        "health.cpu.temperature_c": {"warning_at": 75},
        "performance.inference_latency_ms": {"warning_at": 60, "critical_at": 120},
    }
    legacy_item, snapshot_item = history["events"]
    assert legacy_item["event"]["code"] == "helmet"
    assert legacy_item["device_snapshot"] is None
    assert legacy_item["performance"] is None
    assert snapshot_item["event"]["code"] == "person_detected"
    assert snapshot_item["event"]["occurred_at"].endswith("Z")
    assert snapshot_item["device_snapshot"]["captured_at"].endswith("Z")
    assert snapshot_item["device_snapshot"]["storage"]["usage_percent"] == 79.1
    assert snapshot_item["performance"]["inference_latency_ms"] == 44.2
    latest, older = history["telemetry"]
    assert parse_ts(latest["captured_at"]) > parse_ts(older["captured_at"])
    assert older["health"]["storage"]["usage_percent"] == 88.4
    assert older["health"]["gpu"] is None
    assert older["health"]["network"]["rssi_dbm"] is None
    assert older["performance"]["fps_processed"] == 28.7
    assert latest["health"]["storage"]["usage_percent"] == 0
    assert latest["health"]["cpu"]["usage_percent"] is None
    assert latest["health"]["network"]["latency_ms"] == 0
    assert history["telemetry"][0]["captured_at"] != history["events"][1][
        "device_snapshot"
    ]["captured_at"]
    assert_no_private_metrics(history)

    # Threshold changes are visible on the next read; database checks enforce write rules.
    t.sql(f"DELETE FROM device_thresholds WHERE company_id='{COMPANY}' AND device_id='camera'")
    t.sql(f"""
        INSERT INTO device_thresholds(company_id,device_id,metric_path,warning_at,critical_at)
        VALUES
            ('{COMPANY}','camera','health.storage.usage_percent',70,90),
            ('{COMPANY}','camera','health.cpu.usage_percent',60,80);
    """)
    changed, _ = t.request(DEVICE + "/monitoring?window_minutes=60", token=viewer_token)
    assert changed["thresholds"] == {
        "health.storage.usage_percent": {"warning_at": 70, "critical_at": 90},
        "health.cpu.usage_percent": {"warning_at": 60, "critical_at": 80},
    }

    invalid_health_101 = '{"storage":{"usage_percent":101}}'
    invalid_health_unknown = '{"storage":{"usage_percent":1},"payload":{"secret":1}}'
    invalid_health_media = '{"storage":{"usage_percent":1,"media":"private"}}'
    invalid_health_memory = '{"memory":{"used_mb":-1,"total_mb":0}}'
    invalid_perf = '{"fps_input":-1}'
    for health_sql, perf_sql in (
        (f"'{invalid_health_101}'::jsonb", "NULL"),
        (f"'{invalid_health_unknown}'::jsonb", "NULL"),
        (f"'{invalid_health_media}'::jsonb", "NULL"),
        (f"'{invalid_health_memory}'::jsonb", "NULL"),
        ("'{}'::jsonb", f"'{invalid_perf}'::jsonb"),
    ):
        sql_fails(
            f"INSERT INTO telemetry(company_id,device_id,captured_at,health,performance) "
            f"VALUES ('{COMPANY}','camera',clock_timestamp(),{health_sql},{perf_sql})"
        )
    sql_fails(
        f"UPDATE telemetry SET health='{invalid_health_101}'::jsonb "
        f"WHERE company_id='{COMPANY}' AND device_id='camera'"
    )
    for metric, warning, critical in (
        ("health.network.rssi_dbm", -70, None),
        ("health.storage.media", 1, None),
        ("health.storage.usage_percent", 101, None),
        ("health.storage.usage_percent", 85, 85),
        ("performance.fps_input", -1, None),
    ):
        warning_sql = "NULL" if warning is None else str(warning)
        critical_sql = "NULL" if critical is None else str(critical)
        sql_fails(
            f"INSERT INTO device_thresholds(company_id,device_id,metric_path,warning_at,critical_at) "
            f"VALUES ('{COMPANY}','camera','{metric}',{warning_sql},{critical_sql})"
        )
    sql_fails(
        f"UPDATE device_thresholds SET warning_at=90 "
        f"WHERE company_id='{COMPANY}' AND device_id='camera' "
        f"AND metric_path='health.storage.usage_percent'"
    )

    # Window boundaries, future exclusion and ordering/tie-break on a bulk device.
    window_history, _ = t.request(DEVICE + "/monitoring?window_minutes=60", token=admin_token)
    t.request(
        EVENTS + "/ingest",
        method="POST",
        token=admin_token,
        key=t.key(),
        data={"events": [
            event("old-window", datetime.now(timezone.utc) - timedelta(minutes=180)),
            event("future-window", datetime.now(timezone.utc) + timedelta(minutes=120)),
        ]},
        expect=201,
    )
    recent, _ = t.request(DEVICE + "/monitoring?window_minutes=60", token=admin_token)
    recent_ids = {item["event"]["id"] for item in recent["events"]}
    assert "old-window" not in recent_ids and "future-window" not in recent_ids
    assert recent_ids == {item["event"]["id"] for item in window_history["events"]}
    full, _ = t.request(DEVICE + "/monitoring", token=admin_token)
    full_ids = {item["event"]["id"] for item in full["events"]}
    assert "old-window" in full_ids and "future-window" not in full_ids

    bulk_base = datetime.now(timezone.utc) - timedelta(seconds=5)
    bulk_events = []
    for index in range(101):
        seconds = 1 if index == 2 else index
        occurred = bulk_base - timedelta(seconds=seconds)
        bulk_events.append(
            event(f"bulk-{index:03}", occurred, device_id="bulk")
        )
    for batch in (bulk_events[:100], bulk_events[100:]):
        t.request(
            EVENTS + "/ingest",
            method="POST",
            token=admin_token,
            key=t.key(),
            data={"events": batch},
            expect=201,
        )
    bulk_health = '{"storage":{"usage_percent":1}}'
    t.sql(
        f"INSERT INTO telemetry(company_id,device_id,captured_at,health,performance) "
        f"SELECT '{COMPANY}','bulk',clock_timestamp()-(i * interval '1 second'),"
        f"'{bulk_health}'::jsonb,NULL "
        f"FROM generate_series(0,720) AS series(i)"
    )
    bulk_root = ROOT + "/devices/bulk"
    bulk_history, _ = t.request(bulk_root + "/monitoring?window_minutes=60", token=admin_token)
    assert len(bulk_history["events"]) == 100 and bulk_history["events"][0]["event"]["id"] == "bulk-000"
    assert bulk_history["events"][-1]["event"]["id"] == "bulk-099"
    assert len(bulk_history["telemetry"]) == 720
    assert bulk_history["truncated"] == {"telemetry": True, "events": True}
    ids = [item["event"]["id"] for item in bulk_history["events"]]
    assert ids[0] == "bulk-000" and ids[-1] == "bulk-099"
    for first, second in zip(bulk_history["events"], bulk_history["events"][1:]):
        first_time = parse_ts(first["event"]["occurred_at"])
        second_time = parse_ts(second["event"]["occurred_at"])
        assert first_time >= second_time
        if first_time == second_time:
            assert first["event"]["id"] < second["event"]["id"]
    assert parse_ts(bulk_history["telemetry"][0]["captured_at"]) >= parse_ts(
        bulk_history["telemetry"][-1]["captured_at"]
    )

    # Access restrictions, frozen account and membership revocation keep returning flat errors.
    t.sql(
        f"UPDATE accounts SET frozen=true, restriction_type='ADMIN_BLOCKED', "
        f"restriction_reason='frozen for test' WHERE id='{viewer}'"
    )
    body, _ = t.request(DEVICE + "/monitoring", token=viewer_token, expect=403)
    flat_error(body, "ACCOUNT_FROZEN")
    assert body["restriction"]["type"] == "ADMIN_BLOCKED"
    t.sql(
        f"UPDATE accounts SET frozen=false, restriction_type=NULL, restriction_reason=NULL "
        f"WHERE id='{viewer}'"
    )

    t.sql(
        f"UPDATE companies SET restriction='MAINTENANCE', "
        f"restriction_details='{{\"reason\":\"planned maintenance\"}}'::jsonb WHERE id='{COMPANY}'"
    )
    body, _ = t.request(DEVICE + "/monitoring", token=admin_token, expect=403)
    flat_error(body, "COMPANY_RESTRICTED")
    assert body["restriction"]["type"] == "MAINTENANCE"
    assert body["restriction"]["reason"] == "planned maintenance"
    t.sql(f"UPDATE companies SET restriction=NULL, restriction_details=NULL WHERE id='{COMPANY}'")

    t.sql(f"DELETE FROM memberships WHERE user_id='{viewer}' AND company_id='{COMPANY}'")
    body, _ = t.request(DEVICE + "/monitoring", token=viewer_token, expect=403)
    flat_error(body, "COMPANY_ACCESS_DENIED")

    print("Device monitoring passed: history, DB constraints, optional event fields, limits and access")


if __name__ == "__main__":
    try:
        run()
    finally:
        company_ids = ",".join(f"'{id_}'" for id_ in (COMPANY, OTHER))
        t.sql(
            f"SET statement_timeout='30s'; DELETE FROM device_operations "
            f"WHERE company_id IN ({company_ids}); "
            f"DELETE FROM company_stream_counters WHERE company_id IN ({company_ids}); "
            f"DELETE FROM companies WHERE id IN ({company_ids});"
        )
        if t.ACCOUNTS:
            users = ",".join(f"'{id_}'" for id_ in t.ACCOUNTS)
            t.sql(f"DELETE FROM accounts WHERE id IN ({users});")
