-- Tela's first tables. Times are Zimbabwean local time, as FDMS uses.

CREATE TABLE devices (
    device_id      INTEGER PRIMARY KEY CHECK (device_id > 0),
    -- Where numbering stood when Tela took the device over. 0 for a new one.
    last_day_no    INTEGER NOT NULL CHECK (last_day_no >= 0),
    last_global_no INTEGER NOT NULL CHECK (last_global_no >= 0),
    -- Goes up each time an engine takes the device. Only the latest can save.
    lock_no        INTEGER NOT NULL DEFAULT 0,
    -- Why nothing may be signed, if FDMS has records that are missing here.
    blocked        TEXT
) STRICT;

CREATE TABLE config_history (
    config_id INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id INTEGER NOT NULL REFERENCES devices,
    -- The getConfig response, exactly as FDMS sent it.
    response  TEXT NOT NULL,
    UNIQUE (device_id, config_id)
) STRICT;

CREATE TABLE fiscal_days (
    device_id    INTEGER NOT NULL REFERENCES devices,
    day_no       INTEGER NOT NULL CHECK (day_no > 0),
    opened_at    TEXT NOT NULL,
    config_id    INTEGER NOT NULL,
    state        TEXT NOT NULL
        CHECK (state IN ('opened', 'close_initiated', 'close_failed', 'closed')),
    -- The openDay request, exactly as it will be sent.
    open_request TEXT NOT NULL,
    -- Whether it has been sent at all, even with no answer.
    open_sent    INTEGER NOT NULL DEFAULT 0 CHECK (open_sent IN (0, 1)),
    -- The latest closeDay request, exactly as it is sent.
    close_request TEXT,
    -- FDMS's last word on closing the day.
    close_response TEXT,
    PRIMARY KEY (device_id, day_no),
    FOREIGN KEY (device_id, config_id) REFERENCES config_history (device_id, config_id)
) STRICT;

-- A device has one day at a time.
CREATE UNIQUE INDEX one_unclosed_day ON fiscal_days (device_id) WHERE state <> 'closed';

CREATE TABLE receipts (
    device_id          INTEGER NOT NULL,
    global_no          INTEGER NOT NULL CHECK (global_no > 0),
    day_no             INTEGER NOT NULL,
    receipt_counter    INTEGER NOT NULL CHECK (receipt_counter > 0),
    invoice_no         TEXT NOT NULL,
    -- The receipt that a credit or debit note changes.
    original_global_no INTEGER,
    total_cents        INTEGER NOT NULL,
    hash               TEXT NOT NULL,
    qr_url             TEXT NOT NULL,
    -- The submitReceipt request, exactly as it will be sent.
    request            TEXT NOT NULL,
    state              TEXT NOT NULL CHECK (state IN
        ('queued', 'sending', 'accepted', 'accepted_with_errors', 'needs_attention')),
    -- FDMS's answer, exactly as it came.
    response           TEXT,
    PRIMARY KEY (device_id, global_no),
    UNIQUE (device_id, day_no, receipt_counter),
    UNIQUE (device_id, invoice_no),
    FOREIGN KEY (device_id, day_no) REFERENCES fiscal_days (device_id, day_no),
    FOREIGN KEY (device_id, original_global_no) REFERENCES receipts (device_id, global_no)
) STRICT;

CREATE INDEX receipts_by_original ON receipts (device_id, original_global_no)
    WHERE original_global_no IS NOT NULL;

-- Never reuse or skip a number, whatever the engine asks for.
CREATE TRIGGER receipts_in_order BEFORE INSERT ON receipts
WHEN NEW.global_no IS NOT 1 + COALESCE(
        (SELECT MAX(global_no) FROM receipts WHERE device_id = NEW.device_id),
        (SELECT last_global_no FROM devices WHERE device_id = NEW.device_id))
    OR NEW.receipt_counter IS NOT 1 + COALESCE(
        (SELECT MAX(receipt_counter) FROM receipts
            WHERE device_id = NEW.device_id AND day_no = NEW.day_no), 0)
BEGIN
    SELECT RAISE(ABORT, 'the receipt is out of order');
END;

-- After a failed close, FDMS takes receipts again (§4.7).
CREATE TRIGGER receipts_go_in_an_open_day BEFORE INSERT ON receipts
WHEN NOT EXISTS (SELECT 1 FROM fiscal_days
        WHERE device_id = NEW.device_id AND day_no = NEW.day_no
            AND state IN ('opened', 'close_failed'))
BEGIN
    SELECT RAISE(ABORT, 'the fiscal day is not open');
END;

-- Only the state and the answer of a saved receipt may change.
CREATE TRIGGER receipts_do_not_change BEFORE UPDATE OF
    device_id, global_no, day_no, receipt_counter, invoice_no, original_global_no,
    total_cents, hash, qr_url, request
ON receipts
BEGIN
    SELECT RAISE(ABORT, 'a saved receipt cannot change');
END;

CREATE TRIGGER receipts_are_kept BEFORE DELETE ON receipts
BEGIN
    SELECT RAISE(ABORT, 'a saved receipt cannot be deleted');
END;

CREATE TABLE idempotency_keys (
    device_id   INTEGER NOT NULL,
    key         TEXT NOT NULL,
    -- The SHA-256 of what the app sent with the key, in hex.
    fingerprint TEXT NOT NULL,
    global_no   INTEGER NOT NULL,
    PRIMARY KEY (device_id, key),
    UNIQUE (device_id, global_no),
    FOREIGN KEY (device_id, global_no) REFERENCES receipts (device_id, global_no)
) STRICT;

-- Running totals, checked against the receipts themselves.
CREATE TABLE counters (
    device_id   INTEGER NOT NULL,
    day_no      INTEGER NOT NULL,
    -- Such as 'SALEBYTAX USD 3 15.00' or 'BALANCEBYMONEYTYPE USD CASH'.
    counter     TEXT NOT NULL,
    value_cents INTEGER NOT NULL,
    PRIMARY KEY (device_id, day_no, counter),
    FOREIGN KEY (device_id, day_no) REFERENCES fiscal_days (device_id, day_no)
) STRICT;

-- What is still to be sent, in order. A row with no receipt opens the day.
CREATE TABLE queue (
    position  INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id INTEGER NOT NULL,
    day_no    INTEGER NOT NULL,
    global_no INTEGER,
    UNIQUE (device_id, global_no),
    FOREIGN KEY (device_id, day_no) REFERENCES fiscal_days (device_id, day_no),
    FOREIGN KEY (device_id, global_no) REFERENCES receipts (device_id, global_no)
) STRICT;
