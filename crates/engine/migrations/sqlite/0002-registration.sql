-- How to reach FDMS for each device, and the certificates it has issued.
--
-- These don't refer to the devices table. A certificate has to be saved the
-- moment it arrives, and FDMS can only be asked about earlier numbers after.

CREATE TABLE registrations (
    device_id     INTEGER PRIMARY KEY CHECK (device_id > 0),
    environment   TEXT NOT NULL CHECK (environment IN ('test', 'production')),
    serial_no     TEXT NOT NULL,
    model_name    TEXT NOT NULL,
    model_version TEXT NOT NULL
) STRICT;

-- Test and production number receipts separately, so records can't move.
CREATE TRIGGER a_device_stays_in_its_environment BEFORE UPDATE OF device_id, environment
ON registrations
WHEN NEW.device_id <> OLD.device_id OR NEW.environment <> OLD.environment
BEGIN
    SELECT RAISE(ABORT, 'a device cannot move to another environment');
END;

-- The latest one counts: FDMS stops accepting the others.
CREATE TABLE certificates (
    certificate_id INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id      INTEGER NOT NULL REFERENCES registrations,
    -- As FDMS sent it. It holds nothing secret.
    pem            TEXT NOT NULL
) STRICT;

CREATE TRIGGER certificates_do_not_change BEFORE UPDATE ON certificates
BEGIN
    SELECT RAISE(ABORT, 'a saved certificate cannot change');
END;
