-- Company audit publication stream, catalog revisions and device lifecycle capture.

CREATE TABLE IF NOT EXISTS company_audit_counters (
    company_id uuid PRIMARY KEY REFERENCES companies (id) ON DELETE CASCADE,
    last_publication bigint NOT NULL DEFAULT 0,
    CONSTRAINT chk_company_audit_counter_safe
    CHECK (last_publication >= 0 AND last_publication <= 9007199254740991)
);

CREATE TABLE IF NOT EXISTS company_audit_events (
    event_id text PRIMARY KEY,
    source_audit_id bigint NOT NULL UNIQUE REFERENCES audit_events (id) ON DELETE CASCADE,
    company_id uuid NOT NULL REFERENCES companies (id) ON DELETE CASCADE,
    publication_number bigint NOT NULL CHECK (publication_number >= 1),
    occurred_at timestamptz NOT NULL,
    action_code text NOT NULL,
    actor_type text NOT NULL DEFAULT 'UNKNOWN',
    actor_id text,
    actor_name text,
    target_type text,
    target_id text,
    target_name text,
    linked_device_id text,
    linked_device_name text,
    details jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (company_id, publication_number)
);

CREATE INDEX IF NOT EXISTS idx_company_audit_events_order
ON company_audit_events (company_id, occurred_at DESC, event_id DESC);

CREATE INDEX IF NOT EXISTS idx_company_audit_events_stream
ON company_audit_events (company_id, publication_number);

CREATE INDEX IF NOT EXISTS idx_company_audit_events_action
ON company_audit_events (company_id, action_code, occurred_at DESC, event_id DESC);

CREATE TABLE IF NOT EXISTS company_audit_catalog_revisions (
    revision_id text PRIMARY KEY,
    company_id uuid NOT NULL REFERENCES companies (id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('employees', 'devices')),
    search text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    CONSTRAINT chk_company_audit_catalog_revision_expiry
    CHECK (expires_at > created_at)
);

CREATE INDEX IF NOT EXISTS idx_company_audit_catalog_revisions_expiry
ON company_audit_catalog_revisions (company_id, expires_at);

CREATE TABLE IF NOT EXISTS company_audit_catalog_items (
    revision_id text NOT NULL REFERENCES company_audit_catalog_revisions (
        revision_id
    ) ON DELETE CASCADE,
    id text NOT NULL,
    label text NOT NULL,
    secondary_label text,
    status text,
    label_norm text NOT NULL,
    PRIMARY KEY (revision_id, id)
);

CREATE INDEX IF NOT EXISTS idx_company_audit_catalog_items_order
ON company_audit_catalog_items (revision_id, label_norm, id);

CREATE OR REPLACE FUNCTION company_audit_publish(target_audit_id bigint) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    ev audit_events%ROWTYPE;
    publication bigint;
    actor_display text;
    target_kind text;
    target_key text;
    target_display text;
    linked_device text;
    linked_display text;
    event_key text;
    event_device text;
    event_display text;
    details_value jsonb;
BEGIN
    SELECT * INTO ev FROM audit_events WHERE id = target_audit_id;
    IF NOT FOUND THEN
        RETURN;
    END IF;
    IF EXISTS (
        SELECT 1 FROM company_audit_events WHERE source_audit_id = target_audit_id
    ) THEN
        RETURN;
    END IF;

    details_value := COALESCE(ev.details, '{}'::jsonb);
    IF jsonb_typeof(details_value) IS DISTINCT FROM 'object' THEN
        details_value := '{}'::jsonb;
    END IF;
    INSERT INTO company_audit_counters (company_id)
    VALUES (ev.company_id)
    ON CONFLICT (company_id) DO NOTHING;
    UPDATE company_audit_counters
    SET last_publication = last_publication + 1
    WHERE company_id = ev.company_id
    RETURNING last_publication INTO publication;

    SELECT COALESCE(NULLIF(m.full_name, ''), a.email, ev.user_id::text)
    INTO actor_display
    FROM accounts AS a
    LEFT JOIN memberships AS m
        ON m.user_id = a.id AND m.company_id = ev.company_id
    WHERE a.id = ev.user_id;
    actor_display := COALESCE(actor_display, ev.user_id::text);

    target_key := NULLIF(details_value ->> 'target_user_id', '');
    IF target_key IS NOT NULL THEN
        target_kind := 'EMPLOYEE';
        target_display := NULLIF(details_value ->> 'target_name', '');
        IF target_display IS NULL
            AND target_key ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
            SELECT COALESCE(NULLIF(m.full_name, ''), a.email)
            INTO target_display
            FROM accounts AS a
            LEFT JOIN memberships AS m
                ON m.user_id = a.id AND m.company_id = ev.company_id
            WHERE a.id = target_key::uuid;
        END IF;
    END IF;

    event_key := NULLIF(details_value ->> 'event_id', '');
    IF event_key IS NOT NULL THEN
        SELECT e.device_id, COALESCE(NULLIF(et.name, ''), e.event_type_id, event_key)
        INTO event_device, event_display
        FROM events AS e
        LEFT JOIN event_types AS et
            ON et.company_id = e.company_id AND et.id = e.event_type_id
        WHERE e.company_id = ev.company_id AND e.id = event_key;
        IF target_kind IS NULL THEN
            target_kind := 'INCIDENT';
            target_key := event_key;
            target_display := COALESCE(event_display, event_key);
        END IF;
    END IF;

    IF target_kind IS NULL THEN
        target_key := NULLIF(details_value ->> 'device_id', '');
        IF target_key IS NOT NULL THEN
            target_kind := 'DEVICE';
            target_display := NULLIF(details_value ->> 'device_name', '');
            IF target_display IS NULL THEN
                SELECT d.name
                INTO target_display
                FROM devices AS d
                WHERE d.company_id = ev.company_id AND d.id = target_key;
            END IF;
        END IF;
    END IF;

    IF target_kind = 'DEVICE' THEN
        linked_device := target_key;
        linked_display := target_display;
    END IF;
    IF linked_device IS NULL THEN
        linked_device := NULLIF(details_value ->> 'device_id', '');
        IF linked_device IS NOT NULL THEN
            linked_display := NULLIF(details_value ->> 'device_name', '');
            IF linked_display IS NULL THEN
                SELECT d.name
                INTO linked_display
                FROM devices AS d
                WHERE d.company_id = ev.company_id AND d.id = linked_device;
            END IF;
        END IF;
    END IF;
    IF event_key IS NOT NULL AND event_device IS NOT NULL AND target_kind = 'INCIDENT' THEN
        linked_device := event_device;
        SELECT d.name
        INTO linked_display
        FROM devices AS d
        WHERE d.company_id = ev.company_id AND d.id = event_device;
    END IF;

    INSERT INTO company_audit_events (
        event_id,
        source_audit_id,
        company_id,
        publication_number,
        occurred_at,
        action_code,
        actor_type,
        actor_id,
        actor_name,
        target_type,
        target_id,
        target_name,
        linked_device_id,
        linked_device_name,
        details
    )
    VALUES (
        'audit_' || ev.id::text,
        ev.id,
        ev.company_id,
        publication,
        ev.created_at,
        ev.action,
        'EMPLOYEE',
        ev.user_id::text,
        actor_display,
        target_kind,
        target_key,
        target_display,
        linked_device,
        linked_display,
        details_value
    )
    ON CONFLICT (source_audit_id) DO NOTHING;
END $$;

CREATE OR REPLACE FUNCTION company_audit_publish_trigger() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM company_audit_publish(NEW.id);
    RETURN NULL;
END $$;

DROP TRIGGER IF EXISTS company_audit_events_publish ON audit_events;
CREATE TRIGGER company_audit_events_publish
AFTER INSERT ON audit_events
FOR EACH ROW EXECUTE FUNCTION company_audit_publish_trigger();

CREATE OR REPLACE FUNCTION company_audit_backfill() RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    audit_id bigint;
BEGIN
    FOR audit_id IN
        SELECT ae.id
        FROM audit_events AS ae
        WHERE NOT EXISTS (
            SELECT 1
            FROM company_audit_events AS ce
            WHERE ce.source_audit_id = ae.id
        )
        ORDER BY ae.company_id, ae.id
    LOOP
        PERFORM company_audit_publish(audit_id);
    END LOOP;
END $$;

SELECT company_audit_backfill();

CREATE OR REPLACE FUNCTION company_audit_device_change() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    actor_id uuid;
    action_code text;
    event_details jsonb;
    company uuid;
BEGIN
    BEGIN
        actor_id := NULLIF(current_setting('control.audit_actor', true), '')::uuid;
    EXCEPTION
        WHEN OTHERS THEN
            actor_id := NULL;
    END;
    IF actor_id IS NULL OR NOT EXISTS (
        SELECT 1 FROM accounts WHERE id = actor_id
    ) THEN
        RETURN NULL;
    END IF;

    IF TG_OP = 'INSERT' THEN
        company := NEW.company_id;
        action_code := 'DEVICE_ENROLLED';
        event_details := jsonb_build_object(
            'device_id', NEW.id,
            'device_name', NEW.name,
            'name', NEW.name,
            'location_id', NEW.location_id,
            'health', NEW.health
        ) || CASE
            WHEN jsonb_exists(to_jsonb(NEW), 'external_id') THEN jsonb_build_object(
                'external_id', COALESCE(to_jsonb(NEW) -> 'external_id', 'null'::jsonb)
            )
            ELSE '{}'::jsonb
        END;
    ELSIF TG_OP = 'UPDATE' THEN
        IF NEW.company_id IS NOT DISTINCT FROM OLD.company_id
            AND NEW.name IS NOT DISTINCT FROM OLD.name
            AND NEW.location_id IS NOT DISTINCT FROM OLD.location_id
            AND NEW.health IS NOT DISTINCT FROM OLD.health
            AND (to_jsonb(NEW) ->> 'external_id')
                IS NOT DISTINCT FROM (to_jsonb(OLD) ->> 'external_id') THEN
            RETURN NULL;
        END IF;
        company := NEW.company_id;
        action_code := 'DEVICE_SETTINGS_CHANGED';
        event_details := jsonb_build_object(
            'device_id', NEW.id,
            'device_name', NEW.name,
            'before', jsonb_build_object(
                'name', OLD.name,
                'location_id', OLD.location_id,
                'health', OLD.health
            ) || CASE
                WHEN jsonb_exists(to_jsonb(OLD), 'external_id') THEN jsonb_build_object(
                    'external_id', COALESCE(to_jsonb(OLD) -> 'external_id', 'null'::jsonb)
                )
                ELSE '{}'::jsonb
            END,
            'after', jsonb_build_object(
                'name', NEW.name,
                'location_id', NEW.location_id,
                'health', NEW.health
            ) || CASE
                WHEN jsonb_exists(to_jsonb(NEW), 'external_id') THEN jsonb_build_object(
                    'external_id', COALESCE(to_jsonb(NEW) -> 'external_id', 'null'::jsonb)
                )
                ELSE '{}'::jsonb
            END
        );
    ELSE
        company := OLD.company_id;
        action_code := 'DEVICE_DECOMMISSIONED';
        event_details := jsonb_build_object(
            'device_id', OLD.id,
            'device_name', OLD.name,
            'name', OLD.name,
            'location_id', OLD.location_id,
            'health', OLD.health
        ) || CASE
            WHEN jsonb_exists(to_jsonb(OLD), 'external_id') THEN jsonb_build_object(
                'external_id', COALESCE(to_jsonb(OLD) -> 'external_id', 'null'::jsonb)
            )
            ELSE '{}'::jsonb
        END;
    END IF;

    INSERT INTO audit_events (user_id, company_id, action, details)
    SELECT actor_id, company, action_code, event_details
    WHERE EXISTS (SELECT 1 FROM companies WHERE id = company)
        AND EXISTS (SELECT 1 FROM accounts WHERE id = actor_id);
    RETURN NULL;
END $$;

DROP TRIGGER IF EXISTS company_audit_devices_change ON devices;
CREATE TRIGGER company_audit_devices_change
AFTER INSERT OR UPDATE OR DELETE ON devices
FOR EACH ROW EXECUTE FUNCTION company_audit_device_change();
