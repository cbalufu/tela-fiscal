//! Ending the process at every step, then carrying on.
//!
//! The test program starts itself again as a child, which stops dead with no
//! chance to tidy up. This is what a crash or a killed process does. It isn't a
//! power cut: that also depends on the disk doing what it is told.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tela_fiscal_core::{Cents, DeviceId, FiscalDayNo, InvoiceNo, ReceiptGlobalNo};

use super::support::*;
use crate::storage::sqlite::Sqlite;
use crate::storage::{
    ConfigRow, DayRow, KeyRow, LockNo, ReceiptRow, StartingPoint, Storage, StorageError,
    Transaction,
};
use crate::*;

const DATABASE: &str = "TELA_CRASH_DATABASE";
const AT: &str = "TELA_CRASH_AT";
const RECEIPTS: u32 = 3;

/// Ends the process when it has been reached a set number of times.
#[derive(Clone)]
struct Fuse(Arc<AtomicU32>);

impl Fuse {
    fn step(&self) {
        if self.0.fetch_sub(1, Ordering::SeqCst) == 0 {
            std::process::abort();
        }
    }

    /// Two places to stop: just before the call, and just after it.
    fn around<T>(&self, call: impl FnOnce() -> T) -> T {
        self.step();
        let result = call();
        self.step();
        result
    }
}

struct Crashing(Sqlite, Fuse);

struct CrashingTransaction<'a>(Box<dyn Transaction + 'a>, Fuse);

type Stored<T> = std::result::Result<T, StorageError>;

impl Storage for Crashing {
    fn begin(&mut self) -> Stored<Box<dyn Transaction + '_>> {
        let Self(storage, fuse) = self;
        let transaction = fuse.around(|| storage.begin())?;
        Ok(Box::new(CrashingTransaction(transaction, fuse.clone())))
    }
}

impl Transaction for CrashingTransaction<'_> {
    fn add_device(&mut self, device: DeviceId, start: StartingPoint) -> Stored<bool> {
        self.1.around(|| self.0.add_device(device, start))
    }
    fn take_lock(&mut self, device: DeviceId) -> Stored<Option<LockNo>> {
        self.1.around(|| self.0.take_lock(device))
    }
    fn holds_lock(&mut self, device: DeviceId, lock: LockNo) -> Stored<bool> {
        self.0.holds_lock(device, lock)
    }
    fn starting_point(&mut self, device: DeviceId) -> Stored<StartingPoint> {
        self.0.starting_point(device)
    }
    fn add_config(&mut self, device: DeviceId, response: &str) -> Stored<()> {
        self.1.around(|| self.0.add_config(device, response))
    }
    fn latest_config(&mut self, device: DeviceId) -> Stored<Option<ConfigRow>> {
        self.0.latest_config(device)
    }
    fn config(&mut self, device: DeviceId, id: i64) -> Stored<ConfigRow> {
        self.0.config(device, id)
    }
    fn add_day(&mut self, device: DeviceId, day: &DayRow, request: &str) -> Stored<()> {
        self.1.around(|| self.0.add_day(device, day, request))
    }
    fn latest_day(&mut self, device: DeviceId) -> Stored<Option<DayRow>> {
        self.0.latest_day(device)
    }
    fn add_receipt(
        &mut self,
        device: DeviceId,
        receipt: &ReceiptRow,
        key: &IdempotencyKey,
        fingerprint: &str,
        counters: &BTreeMap<String, Cents>,
    ) -> Stored<()> {
        self.1.around(|| {
            self.0
                .add_receipt(device, receipt, key, fingerprint, counters)
        })
    }
    fn receipt_for_key(
        &mut self,
        device: DeviceId,
        key: &IdempotencyKey,
    ) -> Stored<Option<KeyRow>> {
        self.0.receipt_for_key(device, key)
    }
    fn receipt(&mut self, device: DeviceId, no: ReceiptGlobalNo) -> Stored<Option<ReceiptRow>> {
        self.0.receipt(device, no)
    }
    fn latest_receipt(&mut self, device: DeviceId) -> Stored<Option<ReceiptRow>> {
        self.0.latest_receipt(device)
    }
    fn day_receipts(&mut self, device: DeviceId, day: FiscalDayNo) -> Stored<Vec<ReceiptRow>> {
        self.0.day_receipts(device, day)
    }
    fn invoice_no_used(&mut self, device: DeviceId, invoice_no: &InvoiceNo) -> Stored<bool> {
        self.0.invoice_no_used(device, invoice_no)
    }
    fn notes_total(&mut self, device: DeviceId, original: ReceiptGlobalNo) -> Stored<Cents> {
        self.0.notes_total(device, original)
    }
    fn counters(&mut self, device: DeviceId, day: FiscalDayNo) -> Stored<BTreeMap<String, Cents>> {
        self.0.counters(device, day)
    }
    fn commit(self: Box<Self>) -> Stored<()> {
        let Self(transaction, fuse) = *self;
        fuse.around(|| transaction.commit())
    }
}

/// Opens a day and issues receipts, or carries on from wherever it got to.
/// `told` is called with each receipt the app would have printed.
fn trade(engine: &Engine, receipts: u32, mut told: impl FnMut(&SavedReceipt)) -> Result {
    match engine.add_device(device_id()?, LastNumbers::default()) {
        Ok(()) | Err(EngineError::DeviceExists(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let device = engine.device(device_id()?, signer())?;
    device.save_config(CONFIG)?;
    match device.open_day() {
        Ok(_) | Err(EngineError::DayAlreadyOpen) => {}
        Err(error) => return Err(error.into()),
    }
    for no in 1..=receipts {
        let no = no.to_string();
        told(&device.submit(&key_of(&no)?, &sale(&no)?)?);
    }
    Ok(())
}

/// Not a test of its own. Does nothing unless a test below started it.
#[test]
fn child() -> Result {
    let Some(path) = std::env::var_os(DATABASE) else {
        return Ok(());
    };
    let told = |receipt: &SavedReceipt| {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "\ntold {} {}", receipt.global_no, receipt.qr_url);
        let _ = out.flush();
    };
    match std::env::var(AT) {
        Ok(at) => {
            let fuse = Fuse(Arc::new(AtomicU32::new(at.parse()?)));
            let storage = Crashing(Sqlite::open(Path::new(&path))?, fuse);
            let clock = Box::new(TestClock::new());
            trade(
                &Engine::with_storage(Box::new(storage), clock),
                RECEIPTS,
                told,
            )
        }
        // More receipts than there will be time for. The clock moves on with
        // each one, so they never run ahead of it.
        Err(_) => {
            let clock = TestClock::new();
            let engine = Engine::open_with_clock(path, clock.clone())?;
            trade(&engine, u32::MAX, |receipt| {
                told(receipt);
                clock.advance(1);
            })
        }
    }
}

/// What a child printed. A file, because a full pipe would make it wait.
fn output(path: &Path) -> PathBuf {
    path.with_extension("out")
}

fn start(path: &Path, at: Option<u32>) -> Result<Child> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", "tests::crash::child", "--nocapture"])
        .env(DATABASE, path)
        .stdout(File::create(output(path))?)
        .stderr(Stdio::null());
    if let Some(at) = at {
        command.env(AT, at.to_string());
    }
    Ok(command.spawn()?)
}

/// Checks that every receipt the child told the app about is still there,
/// exactly as it was, and that the numbers have no gaps. Returns how many
/// receipts there are.
fn check_records(path: &Path) -> Result<usize> {
    let saved = column(
        path,
        "SELECT global_no || ' ' || qr_url FROM receipts ORDER BY global_no",
    )?;
    for line in std::fs::read_to_string(output(path))?.split_inclusive('\n') {
        // A line without its end was cut off by the kill.
        if let Some(told) = line
            .strip_prefix("told ")
            .and_then(|told| told.strip_suffix('\n'))
        {
            assert!(saved.iter().any(|receipt| receipt == told), "lost: {told}");
        }
    }
    let numbers = column(
        path,
        "SELECT global_no || '/' || receipt_counter FROM receipts ORDER BY global_no",
    )?;
    let expected: Vec<_> = (1..=saved.len()).map(|no| format!("{no}/{no}")).collect();
    assert_eq!(numbers, expected);
    let mut queue = vec!["1:open".to_owned()];
    queue.extend((1..=saved.len()).map(|no| format!("1:{no}")));
    assert_eq!(column(path, QUEUE)?, queue);
    Ok(saved.len())
}

#[test]
fn a_crash_at_any_step_loses_and_repeats_nothing() -> Result {
    // Each step has a process and a database of its own, so they can overlap.
    const AT_ONCE: u32 = 8;
    for first in (0..).step_by(8) {
        let mut children = Vec::new();
        for at in first..first + AT_ONCE {
            let folder = Folder::new()?;
            let child = start(&folder.database(), Some(at))?;
            children.push((folder, child));
        }
        let mut finished = 0;
        for (folder, mut child) in children {
            finished += u32::from(child.wait()?.success());
            let path = folder.database();
            // Opening it again recomputes the chain. The same calls then finish
            // the work without issuing anything twice.
            let engine = Engine::open_with_clock(&path, TestClock::new())?;
            trade(&engine, RECEIPTS, |_| {})?;
            assert_eq!(check_records(&path)?, 3);
            engine.device(device_id()?, signer())?;
        }
        if finished == AT_ONCE {
            // Well past the last step. It must have stopped at some, though.
            assert!(first > 40, "only {first} steps were tried");
            return Ok(());
        }
    }
    Ok(())
}

#[test]
fn a_process_killed_while_busy_leaves_a_good_chain() -> Result {
    let folder = Folder::new()?;
    let path = folder.database();
    let mut receipts = Vec::new();
    for round in 0..10 {
        let mut child = start(&path, None)?;
        std::thread::sleep(Duration::from_millis(150 + round * 37));
        child.kill()?;
        assert!(!child.wait()?.success(), "it finished before it was killed");
        let engine = Engine::open_with_clock(&path, TestClock::new())?;
        trade(&engine, 0, |_| {})?;
        receipts.push(check_records(&path)?);
    }
    assert!(receipts.is_sorted(), "{receipts:?}");
    // It was killed while busy in more than one round.
    assert!(receipts.first() < receipts.last(), "{receipts:?}");
    eprintln!("receipts after each round: {receipts:?}");
    Ok(())
}
