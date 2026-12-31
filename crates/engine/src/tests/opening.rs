//! Opening a database: locks, migrations, damage, and what the file refuses.

use rusqlite::Connection;

use super::support::*;
use crate::storage::migrate::Migration;
use crate::storage::sqlite::{MIGRATIONS, Sqlite};
use crate::*;

/// The migrations that ship, and one more.
fn shipped_and(sql: &'static str) -> Vec<Migration> {
    let mut migrations = MIGRATIONS.to_vec();
    migrations.push(Migration { sql });
    migrations
}

/// A database with one open day and two receipts.
fn with_receipts(folder: &Folder) -> Result {
    let (_engine, device) = open(&folder.database(), &TestClock::new())?;
    device.open_day()?;
    device.submit(&key_of("a")?, &sale("INV-1")?)?;
    device.submit(&key_of("b")?, &sale("INV-2")?)?;
    Ok(())
}

#[test]
fn only_one_engine_can_open_a_database() -> Result {
    let folder = Folder::new()?;
    let engine = Engine::open(folder.database())?;
    assert!(matches!(
        Engine::open(folder.database()),
        Err(OpenError::InUse)
    ));
    // Another way to write the same path.
    let detour = folder.path().join(".").join("tela.db");
    assert!(matches!(Engine::open(detour), Err(OpenError::InUse)));
    drop(engine);
    Engine::open(folder.database())?;
    Ok(())
}

#[test]
fn a_device_taken_again_leaves_the_first_unable_to_save() -> Result {
    let folder = Folder::new()?;
    let (engine, old) = open(&folder.database(), &TestClock::new())?;
    old.open_day()?;
    let new = engine.device(device_id()?, signer())?;
    let refused = old.submit(&key_of("a")?, &sale("INV-1")?);
    assert!(matches!(refused, Err(EngineError::LockLost)));
    assert_eq!(
        new.submit(&key_of("a")?, &sale("INV-1")?)?.global_no.get(),
        1
    );
    Ok(())
}

#[test]
fn someone_elses_file_is_left_alone() -> Result {
    let folder = Folder::new()?;
    let path = folder.database();
    Connection::open(&path)?.execute_batch("CREATE TABLE sales (id INTEGER)")?;
    let before = std::fs::read(&path)?;
    assert!(matches!(Engine::open(&path), Err(OpenError::NotTela)));
    assert_eq!(std::fs::read(&path)?, before);

    let text = folder.path().join("notes.txt");
    std::fs::write(
        &text,
        "not a database, but long enough to be read as one".repeat(50),
    )?;
    assert!(matches!(Engine::open(&text), Err(OpenError::NotTela)));
    Ok(())
}

#[test]
fn a_changed_or_newer_schema_is_refused() -> Result {
    let folder = Folder::new()?;
    let path = folder.database();
    Sqlite::open(&path)?;
    let changed = [Migration { sql: "SELECT 1;" }];
    assert!(matches!(
        Sqlite::open_with(&path, &changed),
        Err(OpenError::MigrationChanged(1))
    ));
    let newer = shipped_and("CREATE TABLE new (id INTEGER);");
    Sqlite::open_with(&path, &newer)?;
    assert!(matches!(
        Sqlite::open(&path),
        Err(OpenError::TooNew { found: 3, known: 2 })
    ));
    Ok(())
}

#[test]
fn a_migration_keeps_receipts_and_makes_a_backup() -> Result {
    let folder = Folder::new()?;
    let path = folder.database();
    with_receipts(&folder)?;
    let receipts = || column(&path, "SELECT request FROM receipts ORDER BY global_no");
    let locks = || column(&path, "SELECT CAST(lock_no AS TEXT) FROM devices");
    let (before, lock) = (receipts()?, locks()?);

    // Fails half way, so none of it stays.
    let failing = shipped_and("CREATE TABLE extra (id INTEGER); SELECT * FROM missing;");
    assert!(Sqlite::open_with(&path, &failing).is_err());
    // Changes a receipt, so it is undone.
    let harmful = shipped_and(
        "DROP TRIGGER receipts_do_not_change;
         UPDATE receipts SET request = '{}' WHERE global_no = 1;",
    );
    assert!(matches!(
        Sqlite::open_with(&path, &harmful),
        Err(OpenError::ReceiptsChanged(3))
    ));
    assert_eq!((receipts()?, locks()?), (before.clone(), lock.clone()));

    let good = shipped_and("CREATE TABLE extra (id INTEGER);");
    Sqlite::open_with(&path, &good)?;
    assert_eq!(receipts()?, before);
    assert_ne!(locks()?, lock);
    let backup = folder.path().join("tela.db.version-2.backup");
    assert_eq!(
        column(&backup, "SELECT request FROM receipts ORDER BY global_no")?,
        before
    );
    // The backup is a database that the old version can open.
    open(&backup, &TestClock::new())?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn only_its_owner_can_read_what_a_database_holds() -> Result {
    use std::os::unix::fs::PermissionsExt;

    // The folder lets everyone in, as one that was there already can.
    let folder = Folder::new()?;
    std::fs::set_permissions(folder.path(), PermissionsExt::from_mode(0o755))?;
    with_receipts(&folder)?;
    let more = shipped_and("CREATE TABLE extra (id INTEGER);");
    // Open, so that SQLite's own files are there too.
    let _open = Sqlite::open_with(&folder.database(), &more)?;
    let mut names = Vec::new();
    for file in std::fs::read_dir(folder.path())? {
        let file = file?;
        let name = file.file_name().to_string_lossy().into_owned();
        assert_eq!(
            file.metadata()?.permissions().mode() & 0o777,
            0o600,
            "{name}"
        );
        names.push(name);
    }
    for expected in ["tela.db", "tela.db-wal", "tela.db.version-2.backup"] {
        assert!(names.iter().any(|name| name == expected), "{names:?}");
    }
    Ok(())
}

#[test]
fn records_that_do_not_agree_stop_the_device() -> Result {
    for (damage, what) in [
        (
            "DROP TRIGGER receipts_do_not_change;
             UPDATE receipts SET request = replace(request, '11.55', '11.56') WHERE global_no = 1;",
            "its request doesn't match its record",
        ),
        (
            "DROP TRIGGER receipts_do_not_change;
             UPDATE receipts SET request = replace(request, '08:00:01', '08:00:00')
                WHERE global_no = 1;",
            "its hash is wrong",
        ),
        (
            "DROP TRIGGER receipts_are_kept;
             PRAGMA foreign_keys = OFF;
             DELETE FROM receipts WHERE global_no = 1;",
            "a number is missing before it",
        ),
        (
            "UPDATE counters SET value_cents = value_cents + 1;",
            "the day's totals don't match its receipts",
        ),
    ] {
        let folder = Folder::new()?;
        with_receipts(&folder)?;
        Connection::open(folder.database())?.execute_batch(damage)?;
        let engine = Engine::open(folder.database())?;
        match engine.device(device_id()?, signer()) {
            Err(EngineError::ChainBroken { what: found, .. }) => assert_eq!(found, what),
            _ => return Err(format!("not noticed: {what}").into()),
        }
    }
    Ok(())
}

/// The file refuses these whatever the engine asks, so a mistake in the engine
/// can't break the chain either.
#[test]
fn the_database_itself_refuses_to_break_the_rules() -> Result {
    let folder = Folder::new()?;
    with_receipts(&folder)?;
    let connection = Connection::open(folder.database())?;
    let copy = |changes: &str| {
        format!(
            "INSERT INTO receipts SELECT device_id, {changes}, original_global_no, total_cents,
                hash, qr_url, request, 'queued', NULL FROM receipts WHERE global_no = 2"
        )
    };
    for (sql, expected) in [
        (copy("2, day_no, 3, 'INV-3'"), "out of order"),
        (copy("4, day_no, 3, 'INV-3'"), "out of order"),
        (copy("3, day_no, 4, 'INV-3'"), "out of order"),
        (copy("3, day_no, 3, 'INV-2'"), "UNIQUE"),
        (copy("3, 2, 1, 'INV-3'"), "not open"),
        (
            "UPDATE receipts SET request = ''".to_owned(),
            "cannot change",
        ),
        ("UPDATE receipts SET state = 'lost'".to_owned(), "CHECK"),
        ("DELETE FROM receipts".to_owned(), "cannot be deleted"),
        (
            "INSERT INTO fiscal_days (device_id, day_no, opened_at, config_id, state, open_request)
                SELECT device_id, 2, opened_at, config_id, 'opened', ''
                FROM fiscal_days"
                .to_owned(),
            "UNIQUE",
        ),
        (
            "INSERT INTO idempotency_keys VALUES (321, 'a', '', 2)".to_owned(),
            "UNIQUE",
        ),
    ] {
        let error = connection.execute(&sql, []).err().ok_or(sql.clone())?;
        assert!(error.to_string().contains(expected), "{sql}: {error}");
    }
    connection.execute(&copy("3, day_no, 3, 'INV-3'"), [])?;
    Ok(())
}

#[test]
fn a_damaged_file_is_noticed() -> Result {
    let folder = Folder::new()?;
    let path = folder.database();
    with_receipts(&folder)?;
    let mut bytes = std::fs::read(&path)?;
    // Everything after the first page, which holds the header and the tables'
    // definitions.
    let page = usize::from(u16::from_be_bytes([bytes[16], bytes[17]]));
    for byte in bytes.iter_mut().skip(page) {
        *byte = 0xA5;
    }
    std::fs::write(&path, bytes)?;
    assert!(Engine::open(&path).is_err());
    Ok(())
}
