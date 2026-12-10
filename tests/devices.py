"""End-to-end regression coverage for the tenant devices overview and mutations."""
import uuid
from concurrent.futures import ThreadPoolExecutor

import compose_smoke as t

COMPANY = str(uuid.uuid4())
OTHER = str(uuid.uuid4())
ROOT = f"/api/v1/companies/{COMPANY}"
EVENTS = ROOT + "/events"
OVERVIEW = ROOT + "/devices/overview"


def flat_error(body, code, fields=None):
    assert body["error"] == body["error_code"] == code, body
    assert isinstance(body["message"], str) and body["message"], body
    assert isinstance(body["invalid_fields"], list), body
    if fields is not None:
        assert set(fields).issubset(set(body["invalid_fields"])), body


def audit_count(company, action, device_id):
    return int(
        t.sql(
            f"SELECT count(*) FROM audit_events "
            f"WHERE company_id='{company}' AND action='{action}' "
            f"AND details->>'device_id'='{device_id}'"
        )
    )


def run():
    admin, admin_tokens = t.create_account()
    viewer, viewer_tokens = t.create_account()
    outsider, outsider_tokens = t.create_account()
    other_admin, other_tokens = t.create_account()
    admin_token = admin_tokens["access_token"]
    viewer_token = viewer_tokens["access_token"]
    outsider_token = outsider_tokens["access_token"]
    other_token = other_tokens["access_token"]

    t.sql(f"""
        INSERT INTO companies(id,name) VALUES
            ('{COMPANY}','Devices integration {COMPANY}'),
            ('{OTHER}','Devices other {OTHER}');
        INSERT INTO memberships(user_id,company_id,role) VALUES
            ('{admin}','{COMPANY}','ADMIN'),
            ('{viewer}','{COMPANY}','OBSERVER'),
            ('{other_admin}','{OTHER}','ADMIN');
        INSERT INTO memberships(user_id,company_id,permissions) VALUES
            ('{outsider}','{COMPANY}',ARRAY[]::text[]);
    """)

    # Read permissions, empty overview, ETag/304 and tenant separation.
    body, _ = t.request(OVERVIEW, expect=401)
    flat_error(body, "AUTH_REQUIRED")
    body, _ = t.request(OVERVIEW, token=outsider_token, expect=403)
    flat_error(body, "PERMISSION_DENIED")
    empty, first_headers = t.request(OVERVIEW, token=viewer_token)
    assert empty == {"locations": [], "devices": []}
    first_etag = first_headers["ETag"]
    not_modified, cached_headers = t.request(
        OVERVIEW, token=viewer_token, extra={"If-None-Match": first_etag}, expect=304
    )
    assert not_modified == b"" and cached_headers["ETag"] == first_etag
    other_overview, _ = t.request(
        f"/api/v1/companies/{OTHER}/devices/overview", token=other_token
    )
    assert other_overview == {"locations": [], "devices": []}

    # Location validation, idempotency, duplicate rules and updates.
    body, _ = t.request(
        ROOT + "/locations", method="POST", token=viewer_token,
        data={"name": "Denied"}, key=t.key(), expect=403
    )
    flat_error(body, "PERMISSION_DENIED")
    body, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data={"name": "Missing key"}, expect=422
    )
    flat_error(body, "VALIDATION_ERROR", ["idempotency_key"])
    body, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data={"name": "Bad key"}, key="not-a-uuid", expect=422
    )
    flat_error(body, "VALIDATION_ERROR", ["idempotency_key"])
    for invalid_name in ("", "   ", "x" * 121):
        body, _ = t.request(
            ROOT + "/locations", method="POST", token=admin_token,
            data={"name": invalid_name}, key=t.key(), expect=422
        )
        flat_error(body, "VALIDATION_ERROR", ["name"])
    body, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data={"name": "Assembly", "extra": True}, key=t.key(), expect=422
    )
    flat_error(body, "VALIDATION_ERROR", ["extra"])

    location_key = t.key()
    location_body = {"name": "  Assembly  "}
    location_one, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data=location_body, key=location_key, expect=201
    )
    assert location_one["name"] == "Assembly" and location_one["id"]
    assert set(location_one) == {"id", "name"}
    replayed_location, replay_headers = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data=location_body, key=location_key, expect=201
    )
    assert replayed_location == location_one
    assert replay_headers["X-Idempotency-Replayed"] == "true"
    mismatch, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data={"name": "Changed"}, key=location_key, expect=422
    )
    flat_error(mismatch, "IDEMPOTENCY_KEY_PAYLOAD_MISMATCH")
    body, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data={"name": "assembly"}, key=t.key(), expect=409
    )
    flat_error(body, "DUPLICATE_LOCATION")

    location_two, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data={"name": "Storage"}, key=t.key(), expect=201
    )
    location_one_id = location_one["id"]
    location_two_id = location_two["id"]
    body, _ = t.request(
        ROOT + f"/locations/{location_one_id}", method="PATCH", token=admin_token,
        data={"name": "storage"}, expect=409
    )
    flat_error(body, "DUPLICATE_LOCATION")
    renamed, _ = t.request(
        ROOT + f"/locations/{location_one_id}", method="PATCH", token=admin_token,
        data={"name": "Assembly Line"}, expect=200
    )
    assert renamed == {"id": location_one_id, "name": "Assembly Line"}
    body, _ = t.request(
        ROOT + "/locations/missing", method="PATCH", token=admin_token,
        data={"name": "Nope"}, expect=404
    )
    flat_error(body, "RESOURCE_NOT_FOUND")
    body, _ = t.request(
        ROOT + f"/locations/{location_one_id}", method="PATCH", token=admin_token,
        data={"name": " "}, expect=422
    )
    flat_error(body, "VALIDATION_ERROR", ["name"])
    body, _ = t.request(
        ROOT + f"/locations/{location_one_id}", method="PATCH", token=viewer_token,
        data={"name": "Denied"}, expect=403
    )
    flat_error(body, "PERMISSION_DENIED")

    # Device validation, idempotency, duplicates, patch semantics and status mapping.
    valid_device = {
        "location_id": location_one_id,
        "external_id": "cam-001",
        "name": "Camera 1",
    }
    body, _ = t.request(
        ROOT + "/devices", method="POST", token=viewer_token,
        data=valid_device, key=t.key(), expect=403
    )
    flat_error(body, "PERMISSION_DENIED")
    body, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data=valid_device, expect=422
    )
    flat_error(body, "VALIDATION_ERROR", ["idempotency_key"])
    body, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data={"location_id": " ", "external_id": "bad id", "name": "x" * 121},
        key=t.key(), expect=422
    )
    flat_error(body, "VALIDATION_ERROR", ["location_id", "external_id", "name"])
    body, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data={
            "location_id": "missing-location",
            "external_id": "cam-missing",
            "name": "Missing location",
        },
        key=t.key(), expect=404
    )
    flat_error(body, "RESOURCE_NOT_FOUND")

    device_key = t.key()
    device_one, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data=valid_device, key=device_key, expect=201
    )
    device_one_id = device_one["id"]
    assert device_one == {
        "id": device_one_id,
        "location_id": location_one_id,
        "external_id": "cam-001",
        "name": "Camera 1",
        "status": "UNKNOWN",
    }
    replayed_device, replay_headers = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data=valid_device, key=device_key, expect=201
    )
    assert replayed_device == device_one
    assert replay_headers["X-Idempotency-Replayed"] == "true"
    body, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data={"location_id": location_one_id, "external_id": "cam-001", "name": "Other"},
        key=device_key, expect=422
    )
    flat_error(body, "IDEMPOTENCY_KEY_PAYLOAD_MISMATCH")
    body, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data={
            "location_id": location_one_id,
            "external_id": "CAM-001",
            "name": "Duplicate",
        },
        key=t.key(), expect=409
    )
    flat_error(body, "DUPLICATE_DEVICE")
    device_other_location, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data={
            "location_id": location_two_id,
            "external_id": "cam-001",
            "name": "Camera in storage",
        },
        key=t.key(), expect=201
    )
    device_two, _ = t.request(
        ROOT + "/devices", method="POST", token=admin_token,
        data={
            "location_id": location_one_id,
            "external_id": "cam-002",
            "name": "Camera 2",
        },
        key=t.key(), expect=201
    )
    device_two_id = device_two["id"]

    body, _ = t.request(
        ROOT + "/devices/missing", method="PATCH", token=admin_token,
        data=valid_device, expect=404
    )
    flat_error(body, "RESOURCE_NOT_FOUND")
    body, _ = t.request(
        ROOT + f"/devices/{device_two_id}", method="PATCH", token=admin_token,
        data={
            "location_id": "missing-location",
            "external_id": "cam-002",
            "name": "Camera 2",
        },
        expect=404
    )
    flat_error(body, "RESOURCE_NOT_FOUND")
    body, _ = t.request(
        ROOT + f"/devices/{device_two_id}", method="PATCH", token=admin_token,
        data={
            "location_id": location_one_id,
            "external_id": "CAM-001",
            "name": "Camera 2",
        },
        expect=409
    )
    flat_error(body, "DUPLICATE_DEVICE")
    no_op, _ = t.request(
        ROOT + f"/devices/{device_two_id}", method="PATCH", token=admin_token,
        data={
            "location_id": location_one_id,
            "external_id": "cam-002",
            "name": "Camera 2",
        },
        expect=200
    )
    assert no_op == device_two
    moved, _ = t.request(
        ROOT + f"/devices/{device_one_id}", method="PATCH", token=admin_token,
        data={
            "location_id": location_two_id,
            "external_id": "cam-001",
            "name": "Camera 1 moved",
        },
        expect=409
    )
    flat_error(moved, "DUPLICATE_DEVICE")
    body, _ = t.request(
        ROOT + f"/devices/{device_one_id}", method="PATCH", token=viewer_token,
        data=valid_device, expect=403
    )
    flat_error(body, "PERMISSION_DENIED")

    # Legacy rows without external_id migrate/fallback to id; health maps to UI statuses.
    t.sql(f"""
        INSERT INTO devices(company_id,id,name,location_id,health) VALUES
            ('{COMPANY}','legacy-ok','Legacy OK','{location_one_id}','OK'),
            ('{COMPANY}','legacy-critical','Legacy Critical','{location_one_id}','CRITICAL'),
            ('{COMPANY}','legacy-warning','Legacy Warning','{location_one_id}','WARNING'),
            ('{COMPANY}','legacy-unknown','Legacy Unknown','{location_one_id}','UNKNOWN');
    """)
    overview, overview_headers = t.request(OVERVIEW, token=viewer_token)
    assert overview_headers["ETag"] != first_etag
    old_etag, _ = t.request(
        OVERVIEW, token=viewer_token, extra={"If-None-Match": first_etag}
    )
    assert old_etag == overview
    locations = {item["id"]: item["name"] for item in overview["locations"]}
    assert locations == {
        location_one_id: "Assembly Line",
        location_two_id: "Storage",
    }
    devices = {item["id"]: item for item in overview["devices"]}
    assert devices[device_one_id]["status"] == "UNKNOWN"
    assert devices["legacy-ok"]["status"] == "ONLINE_OK"
    assert devices["legacy-critical"]["status"] == "ERROR"
    assert devices["legacy-warning"]["status"] == "WARNING"
    assert devices["legacy-unknown"]["status"] == "UNKNOWN"
    assert devices["legacy-ok"]["external_id"] == "legacy-ok"
    assert devices["legacy-critical"]["external_id"] == "legacy-critical"

    # Non-empty locations cannot be deleted; empty locations delete with an empty 204.
    body, _ = t.request(
        ROOT + f"/locations/{location_one_id}", method="DELETE",
        token=admin_token, expect=409
    )
    flat_error(body, "LOCATION_NOT_EMPTY")
    temporary, _ = t.request(
        ROOT + "/locations", method="POST", token=admin_token,
        data={"name": "Temporary"}, key=t.key(), expect=201
    )
    deleted_location, _ = t.request(
        ROOT + f"/locations/{temporary['id']}", method="DELETE",
        token=admin_token, expect=204
    )
    assert deleted_location == b""
    body, _ = t.request(
        ROOT + f"/locations/{temporary['id']}", method="DELETE",
        token=admin_token, expect=404
    )
    flat_error(body, "RESOURCE_NOT_FOUND")

    # Device deletion records one audit path, rejects commands without deleting history,
    # and leaves event history intact.
    assert audit_count(COMPANY, "DEVICE_ENROLLED", device_one_id) == 1
    external_only, _ = t.request(
        ROOT + f"/devices/{device_one_id}", method="PATCH", token=admin_token,
        data={
            "location_id": location_one_id,
            "external_id": "cam-001-rekeyed",
            "name": "Camera 1",
        },
        expect=200
    )
    assert external_only["external_id"] == "cam-001-rekeyed"
    assert audit_count(COMPANY, "DEVICE_SETTINGS_CHANGED", device_one_id) == 1
    renamed_device, _ = t.request(
        ROOT + f"/devices/{device_one_id}", method="PATCH", token=admin_token,
        data={
            "location_id": location_one_id,
            "external_id": "cam-001-rekeyed",
            "name": "Camera 1 audit",
        },
        expect=200
    )
    assert renamed_device["name"] == "Camera 1 audit"
    assert audit_count(COMPANY, "DEVICE_SETTINGS_CHANGED", device_one_id) == 2
    combined, _ = t.request(
        ROOT + f"/devices/{device_one_id}", method="PATCH", token=admin_token,
        data={
            "location_id": location_one_id,
            "external_id": "cam-001-combined",
            "name": "Camera 1 combined",
        },
        expect=200
    )
    assert combined["external_id"] == "cam-001-combined"
    assert audit_count(COMPANY, "DEVICE_SETTINGS_CHANGED", device_one_id) == 3

    t.sql(f"""
        INSERT INTO device_operations(id,company_id,device_id,user_id,command)
        VALUES (
            '{uuid.uuid4()}','{COMPANY}','{device_one_id}','{admin}','DEVICE_RESTART'
        );
    """)
    body, _ = t.request(
        ROOT + f"/devices/{device_one_id}", method="DELETE",
        token=admin_token, expect=409
    )
    flat_error(body, "DEVICE_IN_USE")
    assert t.sql(
        f"SELECT count(*) FROM device_operations "
        f"WHERE company_id='{COMPANY}' AND device_id='{device_one_id}'"
    ) == "1"
    assert t.sql(
        f"SELECT count(*) FROM devices WHERE company_id='{COMPANY}' AND id='{device_one_id}'"
    ) == "1"

    t.request(
        EVENTS + "/ingest",
        method="POST",
        token=admin_token,
        key=t.key(),
        data={
            "events": [{
                **t.row(f"hist-{device_two_id}"),
                "location_id": location_one_id,
                "device_id": device_two_id,
            }]
        },
        expect=201,
    )
    deleted_device, _ = t.request(
        ROOT + f"/devices/{device_two_id}", method="DELETE",
        token=admin_token, expect=204
    )
    assert deleted_device == b""
    assert audit_count(COMPANY, "DEVICE_DECOMMISSIONED", device_two_id) == 1
    assert t.sql(
        f"SELECT count(*) FROM events "
        f"WHERE company_id='{COMPANY}' AND device_id='{device_two_id}'"
    ) == "1"
    body, _ = t.request(
        ROOT + f"/devices/{device_two_id}", method="DELETE",
        token=admin_token, expect=404
    )
    flat_error(body, "RESOURCE_NOT_FOUND")
    body, _ = t.request(
        ROOT + f"/devices/{device_two_id}", method="DELETE",
        token=viewer_token, expect=403
    )
    flat_error(body, "PERMISSION_DENIED")
    deleted_other_location, _ = t.request(
        ROOT + f"/devices/{device_other_location['id']}", method="DELETE",
        token=admin_token, expect=204
    )
    assert deleted_other_location == b""
    deleted_location_two, _ = t.request(
        ROOT + f"/locations/{location_two_id}", method="DELETE",
        token=admin_token, expect=204
    )
    assert deleted_location_two == b""
    body, _ = t.request(
        f"/api/v1/companies/{OTHER}/devices/{device_one_id}",
        method="DELETE",
        token=other_token,
        expect=404,
    )
    flat_error(body, "RESOURCE_NOT_FOUND")

    # Company-scoped mutation serialization produces contiguous stream outbox entries.
    def create_concurrent(name):
        return t.request(
            ROOT + "/locations", method="POST", token=admin_token,
            data={"name": name}, key=t.key(), expect=201
        )[0]

    with ThreadPoolExecutor(2) as executor:
        concurrent = list(executor.map(create_concurrent, ["Concurrent A", "Concurrent B"]))
    assert {item["name"] for item in concurrent} == {"Concurrent A", "Concurrent B"}
    counter = int(t.sql(
        f"SELECT last_sequence FROM company_stream_counters WHERE company_id='{COMPANY}'"
    ))
    outbox = t.sql(
        f"SELECT count(*)::int || ':' || count(DISTINCT tenant_sequence)::int || ':' || "
        f"min(tenant_sequence)::int || ':' || max(tenant_sequence)::int "
        f"FROM tenant_outbox WHERE company_id='{COMPANY}'"
    )
    assert outbox == f"{counter}:{counter}:1:{counter}", outbox
    assert int(t.sql(
        f"SELECT count(*) FROM tenant_outbox WHERE company_id='{COMPANY}' "
        f"AND payload->'filter_options_updated' IS NOT NULL "
        f"AND payload->'filter_options_updated' <> 'null'::jsonb"
    )) > 0
    assert int(t.sql(
        f"SELECT count(*) FROM tenant_outbox WHERE company_id='{COMPANY}' "
        f"AND payload->'summary_updated' IS NOT NULL "
        f"AND payload->'summary_updated' <> 'null'::jsonb"
    )) > 0
    print("Devices overview and mutation integration passed")


if __name__ == "__main__":
    try:
        run()
    finally:
        company_ids = ",".join(f"'{id_}'" for id_ in (COMPANY, OTHER))
        t.sql(
            f"SET statement_timeout='30s'; "
            f"DELETE FROM device_operations WHERE company_id IN ({company_ids});"
            f"DELETE FROM company_stream_counters WHERE company_id IN ({company_ids});"
            f"DELETE FROM companies WHERE id IN ({company_ids});"
        )
        if t.ACCOUNTS:
            users = ",".join(f"'{id_}'" for id_ in t.ACCOUNTS)
            t.sql(f"DELETE FROM accounts WHERE id IN ({users});")
