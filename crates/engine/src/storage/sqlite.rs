//! SQLite: one file, in WAL mode, synced to disk at every save.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use tela_fiscal_core::{Cents, DeviceId, FiscalDayNo, InvoiceNo, ReceiptCounter, ReceiptGlobalNo};

use super::migrate::{Migration, pending};
use super::{
    ConfigRow, DayRow, DayState, KeyRow, LockNo, QueueRow, ReceiptRow, Result, StartingPoint,
    Storage, StorageError, Transaction,
};
use crate::connection::{DeviceModel, Environment, Registration};
use crate::error::OpenError;
use crate::receipt::{IdempotencyKey, ReceiptState};

pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        sql: include_str!("../../migrations/sqlite/0001-receipts.sql"),
    },
    Migration {
        sql: include_str!("../../migrations/sqlite/0002-registration.sql"),
    },
];

/// How long to wait for another program that is reading or copying the file.
const BUSY: Duration = Duration::from_secs(5);

impl From<rusqlite::Error> for StorageError {
    fn from(error: rusqlite::Error) -> Self {
        Self::new(error)
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error.into())
    }
}

pub(crate) struct Sqlite {
    connection: Connection,
    /// Kept last, so that it is let go after the database is closed.
    _lock: FileLock,
}

/// Keeps a second engine away from the database file.
///
/// It is an exclusive transaction on an empty SQLite file of its own. SQLite
/// already knows how to lock a file on every system Tela runs on, including
/// Android, where Rust's standard library can't. The system lets go of the lock
/// when the process ends, however it ends.
struct FileLock {
    _connection: Connection,
}

impl FileLock {
    fn take(database: &Path) -> Result<Self, OpenError> {
        let path = beside(database, ".lock");
        make_private(&path)?;
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::ZERO)?;
        match connection.execute_batch("BEGIN EXCLUSIVE") {
            Ok(()) => Ok(Self {
                _connection: connection,
            }),
            Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
                Err(OpenError::InUse)
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// Makes an empty file that only its owner can read, unless there is a file
/// already. SQLite would let every user read it, and receipts name buyers. Its
/// other files get the permissions of the database. On Windows they all get the
/// folder's.
fn make_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut options = File::options();
        options.write(true).create_new(true);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(path) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// The path with something added to the file name.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    PathBuf::from(name)
}

impl Sqlite {
    pub(crate) fn open(path: &Path) -> Result<Self, OpenError> {
        Self::open_with(path, MIGRATIONS)
    }

    pub(crate) fn open_with(path: &Path, migrations: &[Migration]) -> Result<Self, OpenError> {
        // Two paths to one file must find the same lock.
        let path = if path.exists() {
            path.canonicalize()?
        } else {
            let folder = match path.parent() {
                Some(folder) if !folder.as_os_str().is_empty() => folder,
                _ => Path::new("."),
            };
            let name = path
                .file_name()
                .ok_or_else(|| std::io::Error::other("the database path has no file name"))?;
            folder.canonicalize()?.join(name)
        };
        let lock = FileLock::take(&path)?;
        make_private(&path)?;
        let mut connection = Connection::open(&path)?;
        connection.busy_timeout(BUSY)?;
        let done = migrations_done(&connection)?;
        let pending = pending(migrations, &done)?;
        make_durable(&connection)?;
        if !done.is_empty() {
            let result: String =
                connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
            if result != "ok" {
                return Err(OpenError::Damaged);
            }
        }
        if !pending.is_empty() {
            if !done.is_empty() {
                back_up(&connection, &path, done.len())?;
            }
            migrate(&mut connection, !done.is_empty(), &pending)?;
            sync_folder(&path)?;
        }
        Ok(Self {
            connection,
            _lock: lock,
        })
    }
}

/// The migrations that have run, with their checksums. Changes nothing, so a
/// file that isn't Tela's is left as it was.
fn migrations_done(connection: &Connection) -> Result<Vec<(u32, String)>, OpenError> {
    let tables: i64 = connection
        .query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| row.get(0))
        .map_err(|error| match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::NotADatabase) => OpenError::NotTela,
            _ => error.into(),
        })?;
    if tables == 0 {
        return Ok(Vec::new());
    }
    if !connection.table_exists(None, "tela_info")? {
        return Err(OpenError::NotTela);
    }
    let mut statement =
        connection.prepare("SELECT migration, checksum FROM tela_info ORDER BY migration")?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Makes a save wait until it is on disk, and checks that SQLite agreed.
fn make_durable(connection: &Connection) -> Result<(), OpenError> {
    let journal: String =
        connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    // An ordinary sync on Apple systems stops at the drive's own cache.
    connection.execute_batch(
        "PRAGMA synchronous = FULL;
         PRAGMA fullfsync = ON;
         PRAGMA checkpoint_fullfsync = ON;
         PRAGMA foreign_keys = ON;",
    )?;
    let synchronous: i64 = connection.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
    let foreign_keys: i64 = connection.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    if journal == "wal" && synchronous == 2 && foreign_keys == 1 {
        Ok(())
    } else {
        Err(OpenError::NotDurable)
    }
}

/// Copies the database before its tables change.
fn back_up(connection: &Connection, path: &Path, version: usize) -> Result<(), OpenError> {
    let backup = beside(path, &format!(".version-{version}.backup"));
    // Written under another name first, so a half-made copy is never taken for
    // a backup.
    let unfinished = beside(&backup, ".unfinished");
    if unfinished.exists() {
        fs::remove_file(&unfinished)?;
    }
    let name = unfinished
        .to_str()
        .ok_or_else(|| std::io::Error::other("the database path is not valid Unicode"))?;
    make_private(&unfinished)?;
    connection.execute("VACUUM INTO ?1", [name])?;
    File::options().write(true).open(&unfinished)?.sync_all()?;
    fs::rename(&unfinished, &backup)?;
    sync_folder(path)
}

/// Makes a new or renamed file's name survive a power cut.
fn sync_folder(path: &Path) -> Result<(), OpenError> {
    // Windows can't open a folder like a file, and doesn't need this.
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        File::open(folder)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Runs each migration in a transaction of its own.
fn migrate(
    connection: &mut Connection,
    has_receipts: bool,
    pending: &[(u32, &Migration)],
) -> Result<(), OpenError> {
    let mut has_receipts = has_receipts;
    for (version, migration) in pending {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = has_receipts
            .then(|| receipts_digest(&transaction))
            .transpose()?;
        transaction.execute_batch(
            "CREATE TABLE IF NOT EXISTS tela_info (
                migration INTEGER PRIMARY KEY,
                checksum  TEXT NOT NULL
            ) STRICT;",
        )?;
        transaction.execute_batch(migration.sql)?;
        if let Some(before) = before {
            if receipts_digest(&transaction)? != before {
                return Err(OpenError::ReceiptsChanged(*version));
            }
            // An engine from before the migration must not save again.
            transaction.execute("UPDATE devices SET lock_no = lock_no + 1", [])?;
        }
        transaction.execute(
            "INSERT INTO tela_info (migration, checksum) VALUES (?1, ?2)",
            params![version, migration.checksum()],
        )?;
        transaction.commit()?;
        has_receipts = true;
    }
    Ok(())
}

/// A digest of every saved receipt. The requests hold the hashes that make the
/// chain, so if this is the same, so is the chain.
fn receipts_digest(connection: &Connection) -> Result<[u8; 32], OpenError> {
    let mut statement = connection.prepare(
        "SELECT device_id, global_no, hash, request FROM receipts ORDER BY device_id, global_no",
    )?;
    let mut rows = statement.query([])?;
    let mut digest = Sha256::new();
    while let Some(row) = rows.next()? {
        digest.update(row.get::<_, i64>(0)?.to_be_bytes());
        digest.update(row.get::<_, i64>(1)?.to_be_bytes());
        for column in [2, 3] {
            // Hashed on its own first, so that two fields can't run together.
            digest.update(Sha256::digest(row.get::<_, String>(column)?));
        }
    }
    Ok(digest.finalize().into())
}

impl Storage for Sqlite {
    fn begin(&mut self) -> Result<Box<dyn Transaction + '_>> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Ok(Box::new(SqliteTransaction(transaction)))
    }
}

struct SqliteTransaction<'a>(rusqlite::Transaction<'a>);

/// Reads a column into one of core's types.
fn parsed<T: core::str::FromStr>(row: &Row<'_>, column: &'static str) -> Result<T> {
    row.get::<_, String>(column)?
        .parse()
        .map_err(|_| StorageError::unreadable(column))
}

fn numbered<T, E>(
    row: &Row<'_>,
    column: &'static str,
    new: impl FnOnce(u32) -> core::result::Result<T, E>,
) -> Result<T> {
    new(row.get(column)?).map_err(|_| StorageError::unreadable(column))
}

fn starting_point(row: &Row<'_>) -> Result<StartingPoint> {
    // 0 is the one number these types refuse, and it means none.
    Ok(StartingPoint {
        last_day_no: FiscalDayNo::new(row.get(0)?).ok(),
        last_global_no: ReceiptGlobalNo::new(row.get(1)?).ok(),
    })
}

const RECEIPT: &str = "SELECT global_no, day_no, receipt_counter, invoice_no, original_global_no,
    total_cents, hash, qr_url, request, state, response FROM receipts";

fn receipt_row(row: &Row<'_>) -> Result<ReceiptRow> {
    let original: Option<u32> = row.get("original_global_no")?;
    Ok(ReceiptRow {
        global_no: numbered(row, "global_no", ReceiptGlobalNo::new)?,
        day_no: numbered(row, "day_no", FiscalDayNo::new)?,
        counter: numbered(row, "receipt_counter", ReceiptCounter::new)?,
        invoice_no: parsed(row, "invoice_no")?,
        original: original
            .map(ReceiptGlobalNo::new)
            .transpose()
            .map_err(|_| StorageError::unreadable("original_global_no"))?,
        total: Cents::new(row.get("total_cents")?),
        hash: parsed(row, "hash")?,
        qr_url: row.get("qr_url")?,
        request: row.get("request")?,
        state: ReceiptState::from_name(&row.get::<_, String>("state")?)
            .ok_or_else(|| StorageError::unreadable("receipt state"))?,
        response: row.get("response")?,
    })
}

impl SqliteTransaction<'_> {
    /// The first row, if there is one.
    fn first<T>(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
        read: impl FnOnce(&Row<'_>) -> Result<T>,
    ) -> Result<Option<T>> {
        let mut statement = self.0.prepare(sql)?;
        let mut rows = statement.query(params)?;
        rows.next()?.map(read).transpose()
    }

    /// Changes exactly one row, or fails.
    fn change(&self, sql: &str, params: impl rusqlite::Params) -> Result<()> {
        match self.run(sql, params)? {
            1 => Ok(()),
            _ => Err(StorageError::unreadable("row to change")),
        }
    }

    fn run(&self, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
        Ok(self.0.prepare(sql)?.execute(params)?)
    }
}

impl Transaction for SqliteTransaction<'_> {
    fn add_device(&mut self, device: DeviceId, start: StartingPoint) -> Result<bool> {
        let added = self.run(
            "INSERT INTO devices (device_id, last_day_no, last_global_no) VALUES (?1, ?2, ?3)
                ON CONFLICT (device_id) DO NOTHING",
            params![
                device.get(),
                start.last_day_no.map_or(0, FiscalDayNo::get),
                start.last_global_no.map_or(0, ReceiptGlobalNo::get),
            ],
        )?;
        Ok(added == 1)
    }

    // The file lock already proves that no other engine is running, so there is
    // no one to wait for. The number still stops anything left over from before.
    fn take_lock(&mut self, device: DeviceId) -> Result<Option<LockNo>> {
        let lock = self
            .0
            .query_row(
                "UPDATE devices SET lock_no = lock_no + 1 WHERE device_id = ?1 RETURNING lock_no",
                [device.get()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(lock.map(LockNo))
    }

    fn holds_lock(&mut self, device: DeviceId, lock: LockNo) -> Result<bool> {
        let latest: Option<i64> = self.first(
            "SELECT lock_no FROM devices WHERE device_id = ?1",
            [device.get()],
            |row| Ok(row.get(0)?),
        )?;
        Ok(latest == Some(lock.0))
    }

    fn starting_point(&mut self, device: DeviceId) -> Result<StartingPoint> {
        self.first(
            "SELECT last_day_no, last_global_no FROM devices WHERE device_id = ?1",
            [device.get()],
            starting_point,
        )?
        .ok_or_else(|| StorageError::unreadable("device"))
    }

    // A trigger refuses another environment.
    fn set_registration(&mut self, registration: &Registration) -> Result<()> {
        self.run(
            "INSERT INTO registrations
                    (device_id, environment, serial_no, model_name, model_version)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT (device_id) DO UPDATE SET
                    environment = excluded.environment, serial_no = excluded.serial_no,
                    model_name = excluded.model_name, model_version = excluded.model_version",
            params![
                registration.device.get(),
                registration.environment.as_str(),
                registration.serial_no.as_str(),
                registration.model.name(),
                registration.model.version(),
            ],
        )?;
        Ok(())
    }

    fn registration(&mut self, device: DeviceId) -> Result<Option<Registration>> {
        self.first(
            "SELECT environment, serial_no, model_name, model_version FROM registrations
                WHERE device_id = ?1",
            [device.get()],
            |row| {
                let (name, version): (String, String) = (row.get(2)?, row.get(3)?);
                Ok(Registration {
                    device,
                    environment: Environment::from_name(&row.get::<_, String>(0)?)
                        .ok_or_else(|| StorageError::unreadable("environment"))?,
                    serial_no: parsed(row, "serial_no")?,
                    model: DeviceModel::new(&name, &version)
                        .map_err(|_| StorageError::unreadable("device model"))?,
                })
            },
        )
    }

    fn registered(&mut self) -> Result<Vec<DeviceId>> {
        let mut statement = self
            .0
            .prepare("SELECT device_id FROM registrations ORDER BY device_id")?;
        let mut rows = statement.query([])?;
        let mut devices = Vec::new();
        while let Some(row) = rows.next()? {
            devices.push(numbered(row, "device_id", DeviceId::new)?);
        }
        Ok(devices)
    }

    fn add_certificate(&mut self, device: DeviceId, pem: &str) -> Result<()> {
        self.run(
            "INSERT INTO certificates (device_id, pem) VALUES (?1, ?2)",
            params![device.get(), pem],
        )?;
        Ok(())
    }

    fn latest_certificate(&mut self, device: DeviceId) -> Result<Option<String>> {
        self.first(
            "SELECT pem FROM certificates WHERE device_id = ?1
                ORDER BY certificate_id DESC LIMIT 1",
            [device.get()],
            |row| Ok(row.get(0)?),
        )
    }

    fn add_config(&mut self, device: DeviceId, response: &str) -> Result<()> {
        self.run(
            "INSERT INTO config_history (device_id, response) VALUES (?1, ?2)",
            params![device.get(), response],
        )?;
        Ok(())
    }

    fn latest_config(&mut self, device: DeviceId) -> Result<Option<ConfigRow>> {
        self.first(
            "SELECT config_id, response FROM config_history WHERE device_id = ?1
                ORDER BY config_id DESC LIMIT 1",
            [device.get()],
            |row| {
                Ok(ConfigRow {
                    id: row.get(0)?,
                    response: row.get(1)?,
                })
            },
        )
    }

    fn config(&mut self, device: DeviceId, id: i64) -> Result<ConfigRow> {
        self.first(
            "SELECT response FROM config_history WHERE device_id = ?1 AND config_id = ?2",
            params![device.get(), id],
            |row| {
                Ok(ConfigRow {
                    id,
                    response: row.get(0)?,
                })
            },
        )?
        .ok_or_else(|| StorageError::unreadable("config"))
    }

    fn add_day(&mut self, device: DeviceId, day: &DayRow, request: &str) -> Result<()> {
        self.run(
            "INSERT INTO fiscal_days (device_id, day_no, opened_at, config_id, state, open_request)
                VALUES (?1, ?2, ?3, ?4, 'opened', ?5)",
            params![
                device.get(),
                day.day_no.get(),
                day.opened_at.to_string(),
                day.config_id,
                request
            ],
        )?;
        self.run(
            "INSERT INTO queue (device_id, day_no) VALUES (?1, ?2)",
            params![device.get(), day.day_no.get()],
        )?;
        Ok(())
    }

    fn latest_day(&mut self, device: DeviceId) -> Result<Option<DayRow>> {
        self.first(
            "SELECT day_no, opened_at, config_id, state FROM fiscal_days WHERE device_id = ?1
                ORDER BY day_no DESC LIMIT 1",
            [device.get()],
            |row| {
                Ok(DayRow {
                    day_no: numbered(row, "day_no", FiscalDayNo::new)?,
                    opened_at: parsed(row, "opened_at")?,
                    config_id: row.get("config_id")?,
                    state: DayState::from_name(&row.get::<_, String>("state")?)
                        .ok_or_else(|| StorageError::unreadable("day state"))?,
                })
            },
        )
    }

    fn add_receipt(
        &mut self,
        device: DeviceId,
        receipt: &ReceiptRow,
        key: &IdempotencyKey,
        fingerprint: &str,
        counters: &BTreeMap<String, Cents>,
    ) -> Result<()> {
        let (device, global_no) = (device.get(), receipt.global_no.get());
        let day_no = receipt.day_no.get();
        self.run(
            "INSERT INTO receipts (device_id, global_no, day_no, receipt_counter, invoice_no,
                    original_global_no, total_cents, hash, qr_url, request, state)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                device,
                global_no,
                day_no,
                receipt.counter.get(),
                receipt.invoice_no.as_str(),
                receipt.original.map(ReceiptGlobalNo::get),
                receipt.total.get(),
                receipt.hash.to_string(),
                receipt.qr_url,
                receipt.request,
                receipt.state.as_str(),
            ],
        )?;
        self.run(
            "INSERT INTO idempotency_keys (device_id, key, fingerprint, global_no)
                VALUES (?1, ?2, ?3, ?4)",
            params![device, key.as_str(), fingerprint, global_no],
        )?;
        for (counter, value) in counters {
            self.run(
                "INSERT INTO counters (device_id, day_no, counter, value_cents)
                    VALUES (?1, ?2, ?3, ?4)
                    ON CONFLICT DO UPDATE SET value_cents = value_cents + excluded.value_cents",
                params![device, day_no, counter, value.get()],
            )?;
        }
        self.run(
            "INSERT INTO queue (device_id, day_no, global_no) VALUES (?1, ?2, ?3)",
            params![device, day_no, global_no],
        )?;
        Ok(())
    }

    fn receipt_for_key(
        &mut self,
        device: DeviceId,
        key: &IdempotencyKey,
    ) -> Result<Option<KeyRow>> {
        self.first(
            "SELECT fingerprint, global_no FROM idempotency_keys
                WHERE device_id = ?1 AND key = ?2",
            params![device.get(), key.as_str()],
            |row| {
                Ok(KeyRow {
                    fingerprint: row.get("fingerprint")?,
                    global_no: numbered(row, "global_no", ReceiptGlobalNo::new)?,
                })
            },
        )
    }

    fn receipt(&mut self, device: DeviceId, no: ReceiptGlobalNo) -> Result<Option<ReceiptRow>> {
        self.first(
            &format!("{RECEIPT} WHERE device_id = ?1 AND global_no = ?2"),
            params![device.get(), no.get()],
            receipt_row,
        )
    }

    fn latest_receipt(&mut self, device: DeviceId) -> Result<Option<ReceiptRow>> {
        self.first(
            &format!("{RECEIPT} WHERE device_id = ?1 ORDER BY global_no DESC LIMIT 1"),
            [device.get()],
            receipt_row,
        )
    }

    fn day_receipts(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<Vec<ReceiptRow>> {
        let mut statement = self.0.prepare(&format!(
            "{RECEIPT} WHERE device_id = ?1 AND day_no = ?2 ORDER BY global_no"
        ))?;
        let mut rows = statement.query(params![device.get(), day.get()])?;
        let mut receipts = Vec::new();
        while let Some(row) = rows.next()? {
            receipts.push(receipt_row(row)?);
        }
        Ok(receipts)
    }

    fn marked_receipts(
        &mut self,
        device: DeviceId,
        day: FiscalDayNo,
    ) -> Result<Vec<(ReceiptGlobalNo, String)>> {
        let mut statement = self.0.prepare(
            "SELECT global_no, response FROM receipts
                WHERE device_id = ?1 AND day_no = ?2 AND state = 'accepted_with_errors'
                ORDER BY global_no",
        )?;
        let mut rows = statement.query(params![device.get(), day.get()])?;
        let mut receipts = Vec::new();
        while let Some(row) = rows.next()? {
            let no = numbered(row, "global_no", ReceiptGlobalNo::new)?;
            receipts.push((no, row.get("response")?));
        }
        Ok(receipts)
    }

    fn invoice_no_used(&mut self, device: DeviceId, invoice_no: &InvoiceNo) -> Result<bool> {
        let found = self.first(
            "SELECT 1 FROM receipts WHERE device_id = ?1 AND invoice_no = ?2",
            params![device.get(), invoice_no.as_str()],
            |_| Ok(()),
        )?;
        Ok(found.is_some())
    }

    fn notes_total(&mut self, device: DeviceId, original: ReceiptGlobalNo) -> Result<Cents> {
        let total = self.first(
            "SELECT COALESCE(SUM(total_cents), 0) FROM receipts
                WHERE device_id = ?1 AND original_global_no = ?2",
            params![device.get(), original.get()],
            |row| Ok(row.get(0)?),
        )?;
        Ok(Cents::new(total.unwrap_or(0)))
    }

    fn counters(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<BTreeMap<String, Cents>> {
        let mut statement = self.0.prepare(
            "SELECT counter, value_cents FROM counters WHERE device_id = ?1 AND day_no = ?2",
        )?;
        let rows = statement.query_map(params![device.get(), day.get()], |row| {
            Ok((row.get(0)?, Cents::new(row.get(1)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn queue_length(&mut self, device: DeviceId) -> Result<u32> {
        let length = self.first(
            "SELECT COUNT(*) FROM queue WHERE device_id = ?1",
            [device.get()],
            |row| Ok(row.get(0)?),
        )?;
        Ok(length.unwrap_or(0))
    }

    fn queue_head(&mut self, device: DeviceId) -> Result<Option<QueueRow>> {
        self.first(
            "SELECT day_no, global_no FROM queue WHERE device_id = ?1 ORDER BY position LIMIT 1",
            [device.get()],
            |row| {
                let global_no: Option<u32> = row.get("global_no")?;
                Ok(QueueRow {
                    day_no: numbered(row, "day_no", FiscalDayNo::new)?,
                    global_no: global_no
                        .map(ReceiptGlobalNo::new)
                        .transpose()
                        .map_err(|_| StorageError::unreadable("global_no"))?,
                })
            },
        )
    }

    fn open_request(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<String> {
        self.first(
            "SELECT open_request FROM fiscal_days WHERE device_id = ?1 AND day_no = ?2",
            params![device.get(), day.get()],
            |row| Ok(row.get(0)?),
        )?
        .ok_or_else(|| StorageError::unreadable("openDay request"))
    }

    fn mark_sent(&mut self, device: DeviceId, item: &QueueRow) -> Result<()> {
        match item.global_no {
            Some(no) => self.change(
                "UPDATE receipts SET state = 'sending' WHERE device_id = ?1 AND global_no = ?2",
                params![device.get(), no.get()],
            ),
            None => self.change(
                "UPDATE fiscal_days SET open_sent = 1 WHERE device_id = ?1 AND day_no = ?2",
                params![device.get(), item.day_no.get()],
            ),
        }
    }

    fn remove_from_queue(&mut self, device: DeviceId, item: &QueueRow) -> Result<()> {
        self.change(
            "DELETE FROM queue WHERE device_id = ?1 AND day_no = ?2 AND global_no IS ?3",
            params![
                device.get(),
                item.day_no.get(),
                item.global_no.map(ReceiptGlobalNo::get)
            ],
        )
    }

    fn set_receipt_state(
        &mut self,
        device: DeviceId,
        no: ReceiptGlobalNo,
        state: ReceiptState,
        response: &str,
    ) -> Result<()> {
        self.change(
            "UPDATE receipts SET state = ?3, response = ?4 WHERE device_id = ?1 AND global_no = ?2",
            params![device.get(), no.get(), state.as_str(), response],
        )
    }

    fn last_sent(&mut self, device: DeviceId) -> Result<StartingPoint> {
        self.first(
            "SELECT
                COALESCE((SELECT MAX(day_no) FROM fiscal_days
                    WHERE device_id = ?1 AND open_sent = 1), last_day_no),
                COALESCE((SELECT MAX(global_no) FROM receipts
                    WHERE device_id = ?1 AND state <> 'queued'), last_global_no)
                FROM devices WHERE device_id = ?1",
            [device.get()],
            starting_point,
        )?
        .ok_or_else(|| StorageError::unreadable("device"))
    }

    fn start_close(&mut self, device: DeviceId, day: FiscalDayNo, request: &str) -> Result<()> {
        self.change(
            "UPDATE fiscal_days SET state = 'close_initiated', close_request = ?3
                WHERE device_id = ?1 AND day_no = ?2 AND state IN ('opened', 'close_failed')",
            params![device.get(), day.get(), request],
        )
    }

    fn close_request(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<String> {
        self.first(
            "SELECT close_request FROM fiscal_days WHERE device_id = ?1 AND day_no = ?2",
            params![device.get(), day.get()],
            |row| Ok(row.get(0)?),
        )?
        .ok_or_else(|| StorageError::unreadable("closeDay request"))
    }

    fn set_day_state(
        &mut self,
        device: DeviceId,
        day: FiscalDayNo,
        state: DayState,
        response: &str,
    ) -> Result<()> {
        self.change(
            "UPDATE fiscal_days SET state = ?3, close_response = ?4
                WHERE device_id = ?1 AND day_no = ?2 AND state <> 'closed'",
            params![device.get(), day.get(), state.as_str(), response],
        )
    }

    fn blocked(&mut self, device: DeviceId) -> Result<Option<String>> {
        self.first(
            "SELECT blocked FROM devices WHERE device_id = ?1",
            [device.get()],
            |row| Ok(row.get(0)?),
        )
        .map(Option::flatten)
    }

    fn set_blocked(&mut self, device: DeviceId, why: Option<&str>) -> Result<()> {
        self.change(
            "UPDATE devices SET blocked = ?2 WHERE device_id = ?1",
            params![device.get(), why],
        )
    }

    fn commit(self: Box<Self>) -> Result<()> {
        Ok(self.0.commit()?)
    }
}
