"""End-to-end HTTP checks for the statistics catalog, snapshots, details and XLSX export."""
import io
import re
import subprocess
import time
import uuid
import zipfile
from urllib.parse import urlencode

import compose_smoke as t

A = str(uuid.uuid4())
B = str(uuid.uuid4())
XLSX_MIME = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"


def sql(statement):
    return t.sql(statement)


def request(path, **kwargs):
    return t.request(path, **kwargs)


def poll(statement, predicate, seconds=25):
    deadline = time.monotonic() + seconds
    value = ""
    while time.monotonic() < deadline:
        value = sql(statement)
        if predicate(value):
            return value
        time.sleep(0.3)
    raise AssertionError((statement, value))


def event_sql(company, event_id, seq, event_type, category, location, device,
              occurred, received, status, erroneous, marker):
    acknowledged_at = f"'{occurred}'" if status == "ACKNOWLEDGED" else "NULL"
    acknowledged_by = f"'{marker}'" if status == "ACKNOWLEDGED" else "NULL"
    erroneous_at = f"'{occurred}'" if erroneous else "NULL"
    erroneous_by = f"'{marker}'" if erroneous else "NULL"
    event_tuple = (
        f"('{company}','{event_id}',{seq},'{event_type}','{category}','{location}',"
        f"'{device}','{occurred}','{received}','')"
    )
    version_tuple = (
        f"('{company}','{event_id}',1,1,1,{seq},NULL,'{status}',"
        f"{acknowledged_at},{acknowledged_by},{str(erroneous).lower()},"
        f"{erroneous_at},{erroneous_by})"
    )
    return event_tuple, version_tuple


def fixture(admin, viewer, canonical_id):
    events = [
        # Company A, local timezone Europe/Riga.
        (A, "=1+1", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-03-01T08:00:00Z", "2025-03-02T05:00:00Z", "ACKNOWLEDGED", False),
        (A, "a-mar1-2", "vest_a", "safety", "warehouse", "cam_moved",
         "2025-03-01T09:00:00Z", "2025-03-01T09:01:00Z", "NEW", False),
        (A, "a-mar1-err", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-03-01T10:00:00Z", "2025-03-01T10:01:00Z", "ACKNOWLEDGED", True),
        (A, "a-mar2-1", "quality_a", "quality", "old_site", "cam_legacy",
         "2025-03-02T12:00:00Z", "2025-03-02T12:01:00Z", "LEGACY_UNKNOWN", False),
        (A, "a-mar1-late", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-03-01T23:30:00Z", "2025-03-03T05:00:00Z", "NEW", False),
        (A, "a-feb1-1", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-02-01T08:00:00Z", "2025-02-01T08:01:00Z", "NEW", False),
        (A, "a-feb2-1", "vest_a", "safety", "warehouse", "cam_moved",
         "2025-02-02T09:00:00Z", "2025-02-02T09:01:00Z", "NEW", False),
        (A, "a-feb3-1", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-02-03T08:00:00Z", "2025-02-03T08:01:00Z", "NEW", False),
        (A, "a-mov-1", "helmet_a", "safety", "workshop", "cam_moved",
         "2025-03-10T08:00:00Z", "2025-03-10T08:01:00Z", "NEW", False),
        (A, "a-mar11-1", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-03-10T22:30:00Z", "2025-03-12T01:00:00Z", "NEW", False),
        (A, "a-mar12-1", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-03-11T22:30:00Z", "2025-03-12T01:00:00Z", "NEW", False),
        (A, "a-dst-1", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-10-26T00:30:00Z", "2025-10-26T00:31:00Z", "NEW", False),
        (A, "a-dst-2", "helmet_a", "safety", "workshop", "cam_helmet",
         "2025-10-26T01:30:00Z", "2025-10-26T01:31:00Z", "NEW", False),
        # Company B, local timezone America/New_York.
        (B, "b-prevday", "helmet_a", "safety", "site", "cam_b",
         "2025-03-11T03:30:00Z", "2025-03-11T03:31:00Z", "NEW", False),
        (B, "b-mar11-early", "hat", "safety", "site", "cam_b",
         "2025-03-11T04:30:00Z", "2025-03-11T04:31:00Z", "NEW", False),
        (B, "b-mar11-late", "helmet_a", "safety", "site", "cam_b",
         "2025-03-12T03:30:00Z", "2025-03-12T03:31:00Z", "NEW", False),
    ]
    sequences = {}
    event_rows = []
    version_rows = []
    for company, event_id, event_type, category, location, device, occurred, received, status, erroneous in events:
        sequences[company] = sequences.get(company, 0) + 1
        event_tuple, version_tuple = event_sql(
            company, event_id, sequences[company], event_type, category, location,
            device, occurred, received, status, erroneous, admin,
        )
        event_rows.append(event_tuple)
        version_rows.append(version_tuple)

    observation_days = [
        (A, "2025-03-01", "workshop", "cam_helmet", "COMPLETE"),
        (A, "2025-03-01", "warehouse", "cam_moved", "COMPLETE"),
        (A, "2025-03-02", "workshop", "cam_helmet", "PARTIAL"),
        (A, "2025-03-03", "workshop", "cam_helmet", "COMPLETE"),
        (A, "2025-03-03", "warehouse", "cam_moved", "COMPLETE"),
        (A, "2025-03-10", "workshop", "cam_moved", "COMPLETE"),
        (A, "2025-03-11", "workshop", "cam_helmet", "COMPLETE"),
        (A, "2025-10-26", "workshop", "cam_helmet", "COMPLETE"),
        (A, "2025-02-01", "workshop", "cam_helmet", "COMPLETE"),
        (A, "2025-02-01", "warehouse", "cam_moved", "COMPLETE"),
        (A, "2025-02-02", "workshop", "cam_helmet", "COMPLETE"),
        (A, "2025-02-02", "warehouse", "cam_moved", "COMPLETE"),
        (A, "2025-02-03", "workshop", "cam_helmet", "COMPLETE"),
        (A, "2025-02-03", "warehouse", "cam_moved", "COMPLETE"),
        (B, "2025-03-11", "site", "cam_b", "COMPLETE"),
    ]
    volumes = [
        (A, "2025-03-01", "workshop", "cam_helmet", "SAFETY", 10, "CAMERA_HOURS"),
        (A, "2025-03-01", "workshop", "cam_helmet", "QUALITY", 50, "ITEMS"),
        (A, "2025-03-01", "warehouse", "cam_moved", "SAFETY", 6, "CAMERA_HOURS"),
        (A, "2025-03-01", "warehouse", "cam_moved", "QUALITY", 30, "ITEMS"),
        (A, "2025-03-02", "workshop", "cam_helmet", "SAFETY", 2, "CAMERA_HOURS"),
        (A, "2025-03-02", "workshop", "cam_helmet", "QUALITY", 10, "ITEMS"),
        (A, "2025-03-03", "workshop", "cam_helmet", "SAFETY", 4, "CAMERA_HOURS"),
        (A, "2025-03-03", "workshop", "cam_helmet", "QUALITY", 20, "ITEMS"),
        (A, "2025-03-03", "warehouse", "cam_moved", "SAFETY", 4, "CAMERA_HOURS"),
        (A, "2025-03-03", "warehouse", "cam_moved", "QUALITY", 20, "ITEMS"),
        (A, "2025-03-10", "workshop", "cam_moved", "SAFETY", 5, "CAMERA_HOURS"),
        (A, "2025-03-10", "workshop", "cam_moved", "QUALITY", 15, "ITEMS"),
        (A, "2025-03-11", "workshop", "cam_helmet", "SAFETY", 3, "CAMERA_HOURS"),
        (A, "2025-03-11", "workshop", "cam_helmet", "QUALITY", 20, "ITEMS"),
        (A, "2025-10-26", "workshop", "cam_helmet", "SAFETY", 4, "CAMERA_HOURS"),
        (A, "2025-10-26", "workshop", "cam_helmet", "QUALITY", 20, "ITEMS"),
        (B, "2025-03-11", "site", "cam_b", "SAFETY", 5, "CAMERA_HOURS"),
        (B, "2025-03-11", "site", "cam_b", "QUALITY", 10, "ITEMS"),
    ]
    for date in ("2025-02-01", "2025-02-02", "2025-02-03"):
        volumes.extend([
            (A, date, "workshop", "cam_helmet", "SAFETY", 4, "CAMERA_HOURS"),
            (A, date, "workshop", "cam_helmet", "QUALITY", 20, "ITEMS"),
            (A, date, "warehouse", "cam_moved", "SAFETY", 4, "CAMERA_HOURS"),
            (A, date, "warehouse", "cam_moved", "QUALITY", 20, "ITEMS"),
        ])
    day_sql = ",".join(
        f"('{c}','{d}','{l}','{dev}','{cov}')" for c, d, l, dev, cov in observation_days
    )
    volume_sql = ",".join(
        f"('{c}','{d}','{l}','{dev}','{dir}',{amount},'{unit}')"
        for c, d, l, dev, dir, amount, unit in volumes
    )
    sql(f"""
        INSERT INTO companies(id,name,business_timezone) VALUES
          ('{A}','Statistics A {A}','Europe/Riga'),
          ('{B}','Statistics B {B}','America/New_York');
        INSERT INTO memberships(user_id,company_id,permissions) VALUES
          ('{admin}','{A}',ARRAY['REPORTS_READ','REPORTS_EXPORT','EVENTS_READ']),
          ('{admin}','{B}',ARRAY['REPORTS_READ','REPORTS_EXPORT','EVENTS_READ']),
          ('{viewer}','{A}',ARRAY['REPORTS_READ']);
        INSERT INTO event_types(company_id,id,name,icon_key) VALUES
          ('{A}','helmet_a','Helmet A','helmet'),
          ('{A}','vest_a','Vest A','vest'),
          ('{A}','quality_a','Quality Item','quality'),
          ('{B}','hat','Mapped Hat B','hat'),
          ('{B}','helmet_a','Helmet B Raw','helmet');
        INSERT INTO locations(company_id,id,name) VALUES
          ('{A}','workshop','Workshop'),
          ('{A}','warehouse','Warehouse'),
          ('{B}','site','Site B');
        INSERT INTO devices(company_id,id,name,location_id) VALUES
          ('{A}','cam_helmet','Helmet Camera','workshop'),
          ('{A}','cam_moved','Moved Camera','warehouse'),
          ('{B}','cam_b','Camera B','site');
        INSERT INTO statistics_type_groups(canonical_id,label)
          VALUES ('{canonical_id}','Helmet Group');
        INSERT INTO statistics_type_mappings(company_id,event_type_id,canonical_id) VALUES
          ('{A}','helmet_a','{canonical_id}'),
          ('{B}','hat','{canonical_id}');
        INSERT INTO events(
          company_id,id,created_sequence,event_type_id,category_code,location_id,device_id,
          occurred_at,received_at,preview_url
        ) VALUES {",".join(event_rows)};
        INSERT INTO event_versions(
          company_id,event_id,event_version,classification_version,acknowledgement_version,
          valid_from_sequence,valid_to_sequence,status,acknowledged_at,acknowledged_by,
          is_erroneous,erroneous_marked_at,erroneous_marked_by
        ) VALUES {",".join(version_rows)};
        UPDATE company_stream_counters SET last_sequence={sequences[A]} WHERE company_id='{A}';
        UPDATE company_stream_counters SET last_sequence={sequences[B]} WHERE company_id='{B}';
        INSERT INTO statistics_observation_days(
          company_id,local_date,location_id,device_id,coverage
        ) VALUES {day_sql};
        INSERT INTO statistics_observation_volumes(
          company_id,local_date,location_id,device_id,direction,volume,unit
        ) VALUES {volume_sql};
        INSERT INTO statistics_observation_hours(
          company_id,local_date,hour,occurrence,location_id,device_id
        ) VALUES ('{A}','2025-03-02',1,1,'workshop','cam_helmet');
        INSERT INTO statistics_event_weights(
          company_id,event_type_id,category_code,direction,coefficient,version,valid_from,valid_to
        ) VALUES
          ('{A}','helmet_a','safety','SAFETY',4.0,'v1','2024-01-01T00:00:00Z',NULL),
          ('{A}','vest_a','safety','SAFETY',2.0,'v1','2024-01-01T00:00:00Z',NULL),
          ('{A}','quality_a','quality','QUALITY',5.0,'v1','2024-01-01T00:00:00Z',NULL),
          ('{B}','hat','safety','SAFETY',6.0,'v1','2024-01-01T00:00:00Z',NULL);
    """)


def selection(companies, start, through, places=None, cameras=None, types=None):
    value = {
        "companies": companies,
        "period": {"from": start, "through": through},
    }
    if places is not None:
        value["places"] = places
    if cameras is not None:
        value["cameras"] = cameras
    if types is not None:
        value["types"] = types
    return value


def snapshot(token, primary, comparison, expect=200):
    body, headers = request(
        "/api/v1/statistics/snapshots",
        method="POST",
        token=token,
        data={"primary": primary, "comparison": comparison},
        expect=expect,
    )
    return body, headers


def details(token, snapshot_id, row_id, *, comparison=False, cursor=None, expect=200):
    params = {"comparison": str(comparison).lower(), "row": row_id}
    if cursor is not None:
        params["cursor"] = cursor
    return request(
        f"/api/v1/statistics/snapshots/{snapshot_id}/details?{urlencode(params)}",
        token=token,
        expect=expect,
    )


def lock_expired_snapshot(snapshot_id):
    """Make the row expired while holding a share lock so cleanup cannot race it away."""
    proc = subprocess.Popen(
        ["docker", "compose", "exec", "-T", "postgres", "psql", "-qAt",
         "-v", "ON_ERROR_STOP=1", "-U", "control", "-d", "control"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    )
    assert proc.stdin is not None and proc.stdout is not None
    proc.stdin.write(
        f"UPDATE statistics_snapshots SET expires_at=clock_timestamp()-interval '1 second' "
        f"WHERE snapshot_id='{snapshot_id}';\n"
        "BEGIN;\n"
        f"WITH locked AS (SELECT 1 FROM statistics_snapshots "
        f"WHERE snapshot_id='{snapshot_id}' FOR SHARE) SELECT count(*) FROM locked;\n"
    )
    proc.stdin.flush()
    locked = ""
    while locked not in ("0", "1"):
        line = proc.stdout.readline()
        assert line, "psql closed before the snapshot lock result"
        locked = line.strip()
    return proc, locked == "1"


def release_snapshot_lock(proc):
    assert proc.stdin is not None
    proc.stdin.write("ROLLBACK;\n")
    proc.stdin.close()
    proc.wait(timeout=5)
    assert proc.returncode == 0


def assert_flat_error(body, code, *, invalid_fields=None, restriction=False):
    assert body["error"] == code, body
    assert body["error_code"] == code, body
    assert isinstance(body["message"], str) and body["message"], body
    assert isinstance(body["invalid_fields"], list), body
    if invalid_fields is not None:
        assert set(body["invalid_fields"]) >= set(invalid_fields), body
    if restriction:
        assert isinstance(body["restriction"], dict) and body["restriction"]["type"], body
    return body


def run():
    admin, admin_tokens = t.create_account()
    viewer, viewer_tokens = t.create_account()
    outsider, outsider_tokens = t.create_account()
    admin_token = admin_tokens["access_token"]
    viewer_token = viewer_tokens["access_token"]
    outsider_token = outsider_tokens["access_token"]
    created_users = [admin, viewer, outsider]
    canonical_id = f"helmets-{uuid.uuid4().hex}"
    try:
        fixture(admin, viewer, canonical_id)

        # Catalog: effective REPORTS_READ companies, explicit type mapping, historical places/cameras.
        catalog, headers = request("/api/v1/statistics/catalog", token=admin_token)
        assert headers["Cache-Control"] == "no-store"
        assert {company["id"] for company in catalog["companies"]} == {A, B}
        for company in catalog["companies"]:
            assert company["canOpenEvents"] is True and company["canExport"] is True
            assert re.fullmatch(r"\d{4}-\d{2}-\d{2}", company["localDate"])
        types = {option["id"]: option for option in catalog["types"]}
        group = types[f"t:{canonical_id}"]
        assert group["label"] == "Helmet Group" and set(group["companyIds"]) == {A, B}
        local_b = types[f"l:{B}:helmet_a"]
        assert set(local_b["companyIds"]) == {B}
        assert types[f"l:{A}:vest_a"]["label"] == "Vest A"
        places = {option["id"]: option for option in catalog["places"]}
        cameras = {option["id"]: option for option in catalog["cameras"]}
        historical_place = f"p:{A}:old_site"
        assert places[historical_place]["archived"] is True
        assert cameras[f"c:{A}:cam_legacy"]["archived"] is True
        assert cameras[f"c:{A}:cam_legacy"]["parentId"] == historical_place
        assert cameras[f"c:{A}:cam_moved"]["parentId"] == f"p:{A}:warehouse"

        viewer_catalog, _ = request("/api/v1/statistics/catalog", token=viewer_token)
        assert [company["id"] for company in viewer_catalog["companies"]] == [A]
        assert viewer_catalog["companies"][0]["canOpenEvents"] is False
        assert viewer_catalog["companies"][0]["canExport"] is False
        outsider_catalog, _ = request("/api/v1/statistics/catalog", token=outsider_token)
        assert outsider_catalog == {"companies": [], "places": [], "cameras": [], "types": []}

        # Main aggregation, comparison pairing, details and XLSX export.
        primary = selection([A], "2025-03-01", "2025-03-03")
        comparison = selection([A], "2025-02-01", "2025-02-03")
        main, headers = snapshot(admin_token, primary, comparison)
        assert headers["Cache-Control"] == "no-store"
        main_id = main["id"]
        current = main["primary"]
        baseline = main["comparison"]
        assert main["comparableDays"] == 2
        assert current["coverage"] == "PARTIAL"
        assert baseline["coverage"] == "COMPLETE"
        assert current["reportingCompanies"] == 1
        assert current["total"] == 5 and baseline["total"] == 3
        assert current["comparableTotal"] == 3 and baseline["comparableTotal"] == 2
        assert (current["reviewed"], current["pending"], current["unknownReview"]) == (2, 2, 1)
        assert current["erroneous"] == 1
        assert [(point["label"], point["count"]) for point in current["daily"]] == [
            ("2025-03-01", 3),
            ("2025-03-02", 2),
            ("2025-03-03", 0),
        ]
        assert [point["count"] for point in baseline["daily"]] == [1, 1, 1]
        assert current["safety"] == {
            "points": 10.0,
            "volume": 26.0,
            "unit": "CAMERA_HOURS",
            "complete": True,
        }
        assert current["quality"]["points"] == 5.0
        assert current["quality"]["volume"] == 130.0
        assert current["quality"]["unit"] == "ITEMS"
        assert baseline["safety"]["points"] == 10.0
        assert baseline["safety"]["volume"] == 24.0
        breakdown_types = current["breakdown"]["TYPES"]
        assert breakdown_types[0]["title"] == "Helmet Group"
        assert breakdown_types[0]["count"] == 2
        assert breakdown_types[0]["codes"] == ["helmet_a"]
        places_rows = {row["title"]: row for row in current["breakdown"]["PLACES"]}
        assert places_rows["Workshop"]["count"] == 2
        assert places_rows["Warehouse"]["count"] == 1
        assert places_rows["old_site"]["count"] == 1

        row_id = breakdown_types[0]["id"]
        detail, detail_headers = details(admin_token, main_id, row_id)
        assert detail_headers["Cache-Control"] == "no-store"
        assert detail["byDay"] == [
            {"id": "day:2025-03-01", "title": "2025-03-01", "note": "", "count": 1, "codes": []},
            {"id": "day:2025-03-02", "title": "2025-03-02", "note": "", "count": 1, "codes": []},
        ]
        assert detail["byCamera"] == [{
            "id": f"camera:{A}:cam_helmet",
            "title": "Helmet Camera",
            "note": "",
            "count": 2,
            "codes": [],
        }]
        assert [event["id"] for event in detail["events"]] == ["a-mar1-late", "=1+1"]
        assert all(event["companyId"] == A and event["camera"] == "Helmet Camera"
                   for event in detail["events"])
        assert detail["nextCursor"] is None
        missing_row, _ = details(admin_token, main_id, row_id, comparison=True, expect=404)
        assert_flat_error(missing_row, "RESOURCE_NOT_FOUND")
        invalid_cursor, _ = details(
            admin_token, main_id, row_id, cursor="invalid-cursor", expect=400,
        )
        assert_flat_error(invalid_cursor, "CURSOR_INVALID")
        bad_query, _ = request(
            f"/api/v1/statistics/snapshots/{main_id}/details?comparison=maybe&row={row_id}",
            token=admin_token, expect=422,
        )
        assert_flat_error(bad_query, "FILTER_INVALID", invalid_fields=["comparison"])

        workbook, export_headers = request(
            f"/api/v1/statistics/snapshots/{main_id}/export", token=admin_token,
        )
        assert export_headers["Content-Type"] == XLSX_MIME
        assert export_headers["Cache-Control"] == "no-store"
        with zipfile.ZipFile(io.BytesIO(workbook)) as archive:
            names = set(archive.namelist())
            assert "xl/charts/chart1.xml" in names
            assert "xl/worksheets/sheet5.xml" in names
            workbook_xml = archive.read("xl/workbook.xml").decode()
            for sheet in ("Parameters", "Summary", "Dynamics", "Breakdown", "Events"):
                assert sheet in workbook_xml
            chart_xml = "".join(
                archive.read(name).decode()
                for name in names
                if "charts/chart" in name and name.endswith(".xml")
            )
            assert "<c:f>" in chart_xml and "Dynamics" in chart_xml and "Breakdown" in chart_xml
            xml_text = "".join(
                archive.read(name).decode(errors="ignore")
                for name in names
                if name.endswith(".xml")
            )
            assert "=1+1" in xml_text
            assert "Helmet Group" in xml_text
            assert "a-mar1-1" not in xml_text
            events_sheet = archive.read("xl/worksheets/sheet5.xml").decode()
            # Header plus 5 primary and 3 comparison event rows.
            assert events_sheet.count("<row ") == 1 + 5 + 3

        # Viewers can read details with REPORTS_READ, but export requires export/events rights.
        viewer_snapshot, _ = snapshot(
            viewer_token,
            selection([A], "2025-03-01", "2025-03-01"),
            selection([A], "2025-02-01", "2025-02-01"),
        )
        viewer_row = viewer_snapshot["primary"]["breakdown"]["TYPES"][0]["id"]
        details(viewer_token, viewer_snapshot["id"], viewer_row)
        denied_export, _ = request(
            f"/api/v1/statistics/snapshots/{viewer_snapshot['id']}/export",
            token=viewer_token, expect=403,
        )
        assert_flat_error(denied_export, "PERMISSION_DENIED")
        request(
            f"/api/v1/statistics/snapshots/{viewer_snapshot['id']}/details?"
            + urlencode({"comparison": "false", "row": viewer_row}),
            token=admin_token, expect=404,
        )
        request(
            f"/api/v1/statistics/snapshots/{main_id}/details?"
            + urlencode({"comparison": "false", "row": row_id}),
            token=viewer_token, expect=404,
        )

        # Reauthorization on every request, revoked membership and restriction details.
        sql(f"DELETE FROM memberships WHERE user_id='{viewer}' AND company_id='{A}'")
        revoked, _ = details(viewer_token, viewer_snapshot["id"], viewer_row, expect=403)
        assert_flat_error(revoked, "COMPANY_ACCESS_DENIED")
        sql(
            f"INSERT INTO memberships(user_id,company_id,permissions) "
            f"VALUES ('{viewer}','{A}',ARRAY['REPORTS_READ'])"
        )
        details(viewer_token, viewer_snapshot["id"], viewer_row)
        sql(f"UPDATE companies SET restriction='BILLING_DEBT' WHERE id='{A}'")
        restricted, _ = details(viewer_token, viewer_snapshot["id"], viewer_row, expect=403)
        assert_flat_error(restricted, "COMPANY_RESTRICTED", restriction=True)
        assert restricted["restriction"]["type"] == "BILLING_DEBT"
        sql(f"UPDATE companies SET restriction=NULL WHERE id='{A}'")

        # Single-day hourly gaps, partial coverage, complete zero and DST fall-back.
        partial, _ = snapshot(
            admin_token,
            selection([A], "2025-03-02", "2025-03-02"),
            selection([A], "2025-03-02", "2025-03-02"),
        )
        assert partial["primary"]["coverage"] == "PARTIAL"
        hourly = partial["primary"]["hourly"]
        assert len(hourly) == 24
        assert hourly[1]["hour"] == 1 and hourly[1]["occurrence"] == 1
        assert hourly[1]["label"] == "01:00" and hourly[1]["count"] == 1
        assert hourly[14]["hour"] == 14 and hourly[14]["count"] is None
        assert partial["primary"]["safety"]["points"] == 4.0
        assert partial["primary"]["safety"]["volume"] == 2.0
        assert partial["primary"]["quality"]["points"] == 5.0
        assert partial["primary"]["quality"]["volume"] == 10.0

        zero, _ = snapshot(
            admin_token,
            selection([A], "2025-03-03", "2025-03-03"),
            selection([A], "2025-03-03", "2025-03-03"),
        )
        assert zero["primary"]["coverage"] == "COMPLETE"
        assert zero["primary"]["total"] == 0
        assert zero["primary"]["daily"][0]["count"] == 0
        assert zero["primary"]["safety"]["points"] == 0.0
        assert zero["primary"]["safety"]["complete"] is True

        unobserved, _ = snapshot(
            admin_token,
            selection([A], "2025-04-01", "2025-04-01"),
            selection([A], "2025-04-01", "2025-04-01"),
        )
        assert unobserved["primary"]["coverage"] == "NOT_OBSERVED"
        assert unobserved["primary"]["total"] is None
        assert unobserved["primary"]["daily"][0]["count"] is None

        no_matches, _ = snapshot(
            admin_token,
            selection([A], "2025-03-10", "2025-03-10", places=[f"p:{A}:warehouse"]),
            selection([A], "2025-03-10", "2025-03-10", places=[f"p:{A}:warehouse"]),
        )
        assert no_matches["primary"]["coverage"] == "NO_MATCHES"
        assert no_matches["primary"]["total"] is None

        scoped, _ = snapshot(
            admin_token,
            selection([A], "2025-03-10", "2025-03-10", places=[f"p:{A}:workshop"]),
            selection([A], "2025-03-10", "2025-03-10", cameras=[f"c:{A}:cam_moved"]),
        )
        assert scoped["primary"]["total"] == 1
        assert scoped["comparison"]["total"] == 1
        assert scoped["primary"]["safety"]["points"] == 4.0
        assert scoped["primary"]["safety"]["volume"] == 5.0
        assert scoped["comparison"]["safety"]["points"] == 4.0
        assert scoped["comparison"]["safety"]["volume"] == 5.0
        assert scoped["comparableDays"] == 0
        assert scoped["primary"]["comparableTotal"] is None
        assert scoped["comparison"]["comparableTotal"] is None

        dst, _ = snapshot(
            admin_token,
            selection([A], "2025-10-26", "2025-10-26"),
            selection([A], "2025-10-26", "2025-10-26"),
        )
        assert dst["primary"]["coverage"] == "COMPLETE"
        assert dst["primary"]["total"] == 2
        dst_hourly = dst["primary"]["hourly"]
        assert len(dst_hourly) == 25
        repeated = [point for point in dst_hourly if point["hour"] == 3]
        assert repeated[0]["occurrence"] == 1 and repeated[0]["label"] == "03:00 (первый)"
        assert repeated[0]["count"] == 1
        assert repeated[1]["occurrence"] == 2 and repeated[1]["label"] == "03:00 (второй)"
        assert repeated[1]["count"] == 1

        # Per-company local dates, explicit cross-company mapping and unknown weights.
        multi, _ = snapshot(
            admin_token,
            selection([A, B], "2025-03-11", "2025-03-11"),
            selection([A, B], "2025-03-11", "2025-03-11"),
        )
        assert multi["primary"]["coverage"] == "COMPLETE"
        assert multi["primary"]["total"] == 3
        multi_types = {row["title"]: row for row in multi["primary"]["breakdown"]["TYPES"]}
        assert multi_types["Helmet Group"]["count"] == 2
        assert multi_types["Helmet Group"]["codes"] == ["hat", "helmet_a"]
        assert multi_types["Helmet B Raw"]["count"] == 1
        assert multi["primary"]["safety"]["points"] is None
        assert multi["primary"]["safety"]["complete"] is False
        assert multi["primary"]["safety"]["volume"] == 8.0
        assert multi["primary"]["quality"]["points"] is None
        assert multi["primary"]["quality"]["complete"] is False

        mapped_only, _ = snapshot(
            admin_token,
            selection([A, B], "2025-03-11", "2025-03-11", types=[f"t:{canonical_id}"]),
            selection([A, B], "2025-03-11", "2025-03-11", types=[f"t:{canonical_id}"]),
        )
        assert mapped_only["primary"]["total"] == 2
        assert len(mapped_only["primary"]["breakdown"]["TYPES"]) == 1
        assert mapped_only["primary"]["breakdown"]["TYPES"][0]["title"] == "Helmet Group"
        assert mapped_only["primary"]["breakdown"]["TYPES"][0]["count"] == 2

        # Filter ownership validation and flat errors.
        foreign, _ = snapshot(
            admin_token,
            selection([A], "2025-03-01", "2025-03-01", places=[f"p:{B}:site"]),
            selection([A], "2025-03-01", "2025-03-01"),
            expect=422,
        )
        assert_flat_error(foreign, "FILTER_INVALID", invalid_fields=["primary.places"])
        invalid_period, _ = snapshot(
            admin_token,
            selection([A], "2025-03-03", "2025-03-01"),
            selection([A], "2025-03-01", "2025-03-01"),
            expect=422,
        )
        assert_flat_error(invalid_period, "FILTER_INVALID", invalid_fields=["primary.period.from"])
        malformed, _ = request(
            "/api/v1/statistics/snapshots", method="POST", token=admin_token,
            data={"primary": {"unexpected": True}}, expect=422,
        )
        assert_flat_error(malformed, "VALIDATION_ERROR")
        unauthorized, _ = request("/api/v1/statistics/catalog", expect=401)
        assert_flat_error(unauthorized, "AUTH_REQUIRED")
        sql(
            f"UPDATE companies SET restriction='MAINTENANCE', restriction_details="
            f"'{{\"reason\":\"hidden-reason\",\"support_contact\":\"hidden-contact\"}}'::jsonb "
            f"WHERE id='{A}'"
        )
        forbidden, _ = snapshot(
            outsider_token,
            selection([A], "2025-03-01", "2025-03-01"),
            selection([A], "2025-03-01", "2025-03-01"),
            expect=403,
        )
        assert_flat_error(forbidden, "COMPANY_ACCESS_DENIED")
        assert "restriction" not in forbidden
        assert "hidden-reason" not in str(forbidden)
        assert "hidden-contact" not in str(forbidden)
        sql(f"UPDATE companies SET restriction=NULL, restriction_details=NULL WHERE id='{A}'")

        # Temporary source outage returns 503 without creating a snapshot.
        sql(
            f"INSERT INTO statistics_source_status(company_id,available) VALUES ('{B}',false) "
            f"ON CONFLICT (company_id) DO UPDATE SET available=false"
        )
        before = sql(f"SELECT count(*) FROM statistics_snapshots WHERE user_id='{admin}'")
        unavailable, _ = snapshot(
            admin_token,
            selection([A], "2025-03-11", "2025-03-11"),
            selection([B], "2025-03-11", "2025-03-11"),
            expect=503,
        )
        assert_flat_error(unavailable, "STATISTICS_SOURCE_UNAVAILABLE")
        assert "id" not in unavailable
        after = sql(f"SELECT count(*) FROM statistics_snapshots WHERE user_id='{admin}'")
        assert after == before
        sql(f"DELETE FROM statistics_source_status WHERE company_id='{B}'")

        # Details pagination cursor is signed and bound to the row and snapshot.
        bulk_events = []
        base = int(sql(f"SELECT coalesce(max(created_sequence),0) FROM events WHERE company_id='{A}'"))
        bulk_events = [
            (
                f"('{A}','bulk-{index:03d}',{base + index},'helmet_a','safety','workshop',"
                f"'cam_helmet',"
                f"timestamptz '2025-05-01T08:00:00Z' + interval '{index} seconds',"
                f"timestamptz '2025-05-01T08:00:00Z' + interval '{index} seconds','')"
            )
            for index in range(1, 106)
        ]
        sql(f"""
            INSERT INTO events(
              company_id,id,created_sequence,event_type_id,category_code,location_id,
              device_id,occurred_at,received_at,preview_url
            ) VALUES {",".join(bulk_events)};
            INSERT INTO event_versions(
              company_id,event_id,event_version,classification_version,
              acknowledgement_version,valid_from_sequence,status,is_erroneous
            )
            SELECT '{A}',id,1,1,1,created_sequence,'NEW',false
            FROM events WHERE company_id='{A}' AND id LIKE 'bulk-%';
            UPDATE company_stream_counters
            SET last_sequence=(SELECT max(created_sequence) FROM events WHERE company_id='{A}')
            WHERE company_id='{A}';
            INSERT INTO statistics_observation_days(
              company_id,local_date,location_id,device_id,coverage
            ) VALUES ('{A}','2025-05-01','workshop','cam_helmet','COMPLETE');
        """)
        bulk, _ = snapshot(
            admin_token,
            selection([A], "2025-05-01", "2025-05-01"),
            selection([A], "2025-05-01", "2025-05-01"),
        )
        bulk_type_row = bulk["primary"]["breakdown"]["TYPES"][0]
        assert bulk_type_row["count"] == 105
        first_page, _ = details(admin_token, bulk["id"], bulk_type_row["id"])
        assert len(first_page["events"]) == 100
        assert first_page["nextCursor"]
        second_page, _ = details(
            admin_token, bulk["id"], bulk_type_row["id"], cursor=first_page["nextCursor"],
        )
        assert len(second_page["events"]) == 5
        assert second_page["nextCursor"] is None
        assert first_page["events"][0]["id"] == "bulk-105"
        assert second_page["events"][-1]["id"] == "bulk-001"
        tampered, _ = details(
            admin_token, bulk["id"], bulk_type_row["id"],
            cursor=first_page["nextCursor"] + "x", expect=400,
        )
        assert_flat_error(tampered, "CURSOR_INVALID")
        other_row = bulk["primary"]["breakdown"]["PLACES"][0]["id"]
        wrong_row, _ = details(
            admin_token, bulk["id"], other_row,
            cursor=first_page["nextCursor"], expect=400,
        )
        assert_flat_error(wrong_row, "CURSOR_INVALID")

        # Expired snapshot returns 410 while the row is pinned, then TTL cleanup removes it.
        localized = None
        expired_id = ""
        for _ in range(3):
            expired, _ = snapshot(
                admin_token,
                selection([A], "2025-03-03", "2025-03-03"),
                selection([A], "2025-03-03", "2025-03-03"),
            )
            expired_id = expired["id"]
            localized, locked = lock_expired_snapshot(expired_id)
            if locked:
                break
            release_snapshot_lock(localized)
            localized = None
        assert localized is not None, "cleanup removed the snapshot before it could be pinned"
        try:
            expired_details, _ = details(admin_token, expired_id, "row_missing", expect=410)
            assert_flat_error(expired_details, "SNAPSHOT_EXPIRED")
            expired_export, _ = request(
                f"/api/v1/statistics/snapshots/{expired_id}/export",
                token=admin_token, expect=410,
            )
            assert_flat_error(expired_export, "SNAPSHOT_EXPIRED")
        finally:
            release_snapshot_lock(localized)
        poll(
            f"SELECT count(*) FROM statistics_snapshots WHERE snapshot_id='{expired_id}'",
            lambda value: value == "0",
        )
        request(
            f"/api/v1/statistics/snapshots/{expired_id}/details?"
            + urlencode({"comparison": "false", "row": "row_missing"}),
            token=admin_token, expect=404,
        )
        print("Statistics API passed: catalog, snapshots, details cursors, XLSX charts, coverage, DST and cleanup")
    finally:
        sql(
            f"DELETE FROM company_stream_counters WHERE company_id IN ('{A}','{B}');"
            f"DELETE FROM companies WHERE id IN ('{A}','{B}');"
            f"DELETE FROM statistics_type_groups WHERE canonical_id='{canonical_id}';"
        )
        if created_users:
            users = ",".join(f"'{user}'" for user in created_users)
            sql(
                f"DELETE FROM statistics_snapshots WHERE user_id IN ({users});"
                f"DELETE FROM accounts WHERE id IN ({users});"
            )


if __name__ == "__main__":
    run()
