-- External device identifiers with legacy id fallback for existing rows and inserts.

ALTER TABLE devices ADD COLUMN IF NOT EXISTS external_id text;

UPDATE devices
SET external_id = id
WHERE external_id IS NULL OR external_id = '';

CREATE OR REPLACE FUNCTION initialize_device_external_id() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.external_id IS NULL OR NEW.external_id = '' THEN
        NEW.external_id := NEW.id;
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS devices_initialize_external_id ON devices;
CREATE TRIGGER devices_initialize_external_id
BEFORE INSERT OR UPDATE ON devices
FOR EACH ROW EXECUTE FUNCTION initialize_device_external_id();

ALTER TABLE devices ALTER COLUMN external_id SET NOT NULL;
