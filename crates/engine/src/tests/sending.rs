//! Sending the queue, closing days, and noticing that FDMS knows more.

use std::sync::Arc;

use fake_fdms::Fault;
use tela_fiscal_core::*;

use super::support::*;
use crate::*;

const DAY: &str = "SELECT day_no || ' ' || state FROM fiscal_days ORDER BY day_no";
const STATES: &str = "SELECT state FROM receipts ORDER BY global_no";

/// The numbers of the receipts that FDMS has, having checked that it found
/// nothing wrong with them.
fn received(fdms: &Direct) -> Vec<u32> {
    let receipts = fdms.0.receipts();
    for receipt in &receipts {
        assert!(receipt.problems.is_empty(), "{receipt:?}");
    }
    receipts.iter().map(|receipt| receipt.global_no).collect()
}

#[test]
fn a_device_knows_where_it_stands_without_a_connection() -> Result {
    let folder = Folder::new()?;
    let fdms = Direct::new()?;
    let (engine, device) = open(&folder.database(), &TestClock::new())?;
    assert_eq!(engine.registered()?, []);
    let new = device.standing()?;
    assert_eq!((new.day, new.last_global_no, new.waiting), (None, None, 0));
    let opened = device.open_day()?;
    device.submit(&key_of("1")?, &sale("INV-1")?)?;
    let standing = device.standing()?;
    let day = standing.day.ok_or("no day")?;
    assert_eq!(
        (day.day_no, day.opened_at),
        (opened.day_no, opened.opened_at)
    );
    assert_eq!((day.state, day.max_hours), (DayState::Opened, 24));
    // The config asks for a warning two hours before the 24 are over.
    for (now, left, soon) in [
        ("2026-12-31T05:59:59", 7201, false),
        ("2026-12-31T06:00:00", 7200, true),
        ("2026-12-31T08:00:01", -1, true),
    ] {
        let now = now.parse()?;
        assert_eq!((day.seconds_left(now), day.closes_soon(now)), (left, soon));
    }
    assert_eq!(standing.last_global_no, Some(ReceiptGlobalNo::FIRST));
    // The opening of the day waits as well.
    assert_eq!((standing.waiting, standing.refused), (2, None));

    device.send_next(&fdms)?;
    fdms.0.fail_after(0, Fault::Refused(400, ""));
    assert!(device.send_next(&fdms).is_err());
    let standing = device.standing()?;
    assert_eq!(standing.refused, Some(ReceiptGlobalNo::FIRST));
    assert_eq!((standing.waiting, standing.blocked), (1, None));
    Ok(())
}

#[test]
fn two_days_are_sent_in_order_and_closed() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let fdms = Direct::new()?;
    let (_engine, device) = open(&folder.database(), &clock)?;
    // Opened and traded without a connection.
    device.open_day()?;
    let sold = device.submit(&key_of("1")?, &sale("INV-1")?)?;
    assert_eq!((sold.state, sold.fdms), (ReceiptState::Queued, None));
    device.submit(&key_of("2")?, &credit("CN-1", 1, "-1.05")?)?;

    let day = FiscalDayNo::FIRST;
    assert_eq!(device.send_next(&fdms)?, Sent::DayOpened(day));
    assert!(matches!(
        device.close_day(&fdms),
        Err(EngineError::NotAllSent)
    ));
    let Sent::Receipt(sent) = device.send_next(&fdms)? else {
        return Err("no receipt was sent".into());
    };
    assert_eq!(
        (sent.global_no.get(), sent.state),
        (1, ReceiptState::Accepted)
    );
    assert_eq!(sent.fdms.map(|answer| answer.receipt_id), Some(1000));
    send_all(&device, &fdms)?;
    assert_eq!(device.close_day(&fdms)?, Closing::InProgress);
    // No more receipts while FDMS works on it.
    assert!(matches!(
        device.submit(&key_of("3")?, &sale("INV-3")?),
        Err(EngineError::DayClosing)
    ));
    assert_eq!(close(&device, &fdms)?, Closing::Closed(day));
    assert!(matches!(
        device.close_day(&fdms),
        Err(EngineError::NoOpenDay)
    ));

    clock.advance(3600);
    assert_eq!(device.open_day()?.day_no.get(), 2);
    let next = device.submit(&key_of("3")?, &sale("INV-3")?)?;
    assert_eq!((next.global_no.get(), next.counter.get()), (3, 1));
    send_all(&device, &fdms)?;
    close(&device, &fdms)?;
    // A day without a sale can be closed too.
    device.open_day()?;
    send_all(&device, &fdms)?;
    close(&device, &fdms)?;
    assert_eq!(received(&fdms), [1, 2, 3]);
    assert_eq!(
        column(&folder.database(), DAY)?,
        ["1 closed", "2 closed", "3 closed"]
    );
    Ok(())
}

/// Every kind of failure, at every call of a day.
#[test]
fn any_failure_is_made_good_by_trying_again() -> Result {
    let faults = [
        Fault::Lost,
        Fault::AnswerLost,
        Fault::ServerError,
        Fault::Garbled,
        Fault::Refused(401, ""),
        Fault::Refused(422, "DEV01"),
    ];
    for fault in faults {
        for calls in 0..9 {
            let folder = Folder::new()?;
            let fdms = Direct::new()?;
            let (_engine, device) = open(&folder.database(), &TestClock::new())?;
            device.open_day()?;
            for no in ["1", "2", "3"] {
                device.submit(&key_of(no)?, &sale(no)?)?;
            }
            fdms.0.fail_after(calls, fault.clone());
            send_all(&device, &fdms).map_err(|e| format!("{fault:?} at {calls}: {e}"))?;
            let mut closing = close(&device, &fdms);
            // FDMS can refuse to close for a reason that passes.
            if matches!(closing, Ok(Closing::Failed { .. })) {
                closing = close(&device, &fdms);
            }
            assert!(
                matches!(closing, Ok(Closing::Closed(_))),
                "{fault:?} at {calls}: {closing:?}"
            );
            assert_eq!(received(&fdms), [1, 2, 3], "{fault:?} at {calls}");
        }
    }
    Ok(())
}

/// FDMS doesn't always put its code in `errorCode`.
#[test]
fn a_code_inside_a_sentence_counts_too() -> Result {
    for calls in 0..9 {
        let folder = Folder::new()?;
        let fdms = Direct::new()?;
        fdms.0.put_codes_in_text();
        let (_engine, device) = open(&folder.database(), &TestClock::new())?;
        device.open_day()?;
        device.submit(&key_of("1")?, &sale("1")?)?;
        // The opening is repeated after this, for one, and FDMS says FISC01.
        fdms.0.fail_after(calls, Fault::AnswerLost);
        send_all(&device, &fdms).map_err(|e| format!("at {calls}: {e}"))?;
        assert!(matches!(close(&device, &fdms)?, Closing::Closed(_)));
        assert_eq!(received(&fdms), [1]);
    }

    let folder = Folder::new()?;
    let fdms = Direct::new()?;
    fdms.0.put_codes_in_text();
    let (_engine, device) = open(&folder.database(), &TestClock::new())?;
    device.open_day()?;
    device.submit(&key_of("1")?, &sale("1")?)?;
    device.send_next(&fdms)?;
    // A longer code that starts the same is another one.
    fdms.0.fail_after(0, Fault::Refused(422, "RCPT020"));
    let other = device.send_next(&fdms);
    assert!(matches!(other, Err(EngineError::FdmsRefused { .. })));
    fdms.0.fail_after(0, Fault::Refused(422, "RCPT02"));
    let refused = device.send_next(&fdms);
    assert!(matches!(refused, Err(EngineError::NeedsAttention(_))));
    Ok(())
}

#[test]
fn a_receipt_that_fdms_cannot_take_stops_the_queue() -> Result {
    let folder = Folder::new()?;
    let fdms = Direct::new()?;
    let (_engine, device) = open(&folder.database(), &TestClock::new())?;
    device.open_day()?;
    let first = device.submit(&key_of("1")?, &sale("1")?)?;
    device.submit(&key_of("2")?, &sale("2")?)?;
    device.send_next(&fdms)?;
    fdms.0.fail_after(0, Fault::Refused(422, "RCPT02"));
    let calls = || fdms.0.calls().len();
    let stuck =
        |result| matches!(result, Err(EngineError::NeedsAttention(no)) if no == first.global_no);
    assert!(stuck(device.send_next(&fdms)));
    let before = calls();
    // It isn't sent again by itself, and nothing goes past it.
    assert!(stuck(device.send_next(&fdms)));
    assert_eq!(calls(), before);
    assert_eq!(
        column(&folder.database(), STATES)?,
        ["needs_attention", "queued"]
    );
    // The shop can go on selling.
    device.submit(&key_of("3")?, &sale("3")?)?;

    device.try_again(first.global_no)?;
    send_all(&device, &fdms)?;
    assert_eq!(received(&fdms), [1, 2, 3]);
    Ok(())
}

#[test]
fn problems_that_fdms_finds_are_kept() -> Result {
    let folder = Folder::new()?;
    // It expects another key, so every signature is wrong.
    let wrong = p256::ecdsa::SigningKey::from_slice(&[7; 32])?;
    let der = p256::pkcs8::EncodePublicKey::to_public_key_der(wrong.verifying_key())?;
    let fake = fake_fdms::FakeFdms::new(device_id()?, Some(der.as_bytes().to_vec()));
    let fdms = Direct(Arc::new(fake));
    let (_engine, device) = open(&folder.database(), &TestClock::new())?;
    device.open_day()?;
    let receipt = device.submit(&key_of("1")?, &sale("1")?)?;
    send_all(&device, &fdms)?;
    let receipt = device.receipt(receipt.global_no)?.ok_or("missing")?;
    assert_eq!(receipt.state, ReceiptState::AcceptedWithErrors);
    let problems = receipt.fdms.ok_or("no answer")?.problems;
    let expected = FdmsProblem {
        rule: "RCPT020".to_owned(),
        color: "Red".to_owned(),
    };
    assert_eq!(problems, [expected]);
    // FDMS won't close the day, and a person does it in the portal.
    assert!(matches!(close(&device, &fdms)?, Closing::Failed { .. }));
    fdms.0.close_by_hand();
    assert_eq!(close(&device, &fdms)?, Closing::Closed(FiscalDayNo::FIRST));
    Ok(())
}

#[test]
fn a_failed_close_can_be_fixed_and_repeated() -> Result {
    let folder = Folder::new()?;
    let fdms = Direct::new()?;
    let (_engine, device) = open(&folder.database(), &TestClock::new())?;
    device.open_day()?;
    device.submit(&key_of("1")?, &sale("1")?)?;
    send_all(&device, &fdms)?;
    fdms.0.fail_next_close("CountersMismatch");
    let code = "CountersMismatch".to_owned();
    assert_eq!(close(&device, &fdms)?, Closing::Failed { code });
    assert!(matches!(
        device.open_day(),
        Err(EngineError::DayAlreadyOpen)
    ));
    // The day takes receipts again, and the next close counts them.
    device.submit(&key_of("2")?, &sale("2")?)?;
    send_all(&device, &fdms)?;
    assert!(matches!(close(&device, &fdms)?, Closing::Closed(_)));
    assert_eq!(received(&fdms), [1, 2]);
    Ok(())
}

#[test]
fn trying_to_close_without_a_connection_does_not_stop_sales() -> Result {
    let folder = Folder::new()?;
    let fdms = Direct::new()?;
    let (_engine, device) = open(&folder.database(), &TestClock::new())?;
    device.open_day()?;
    send_all(&device, &fdms)?;
    fdms.0.fail_after(0, Fault::Lost);
    assert!(matches!(
        device.close_day(&fdms),
        Err(EngineError::NoAnswer(_))
    ));
    device.submit(&key_of("1")?, &sale("1")?)?;
    Ok(())
}

#[test]
fn a_restored_backup_is_noticed_and_blocks_signing() -> Result {
    let folder = Folder::new()?;
    let path = folder.database();
    let clock = TestClock::new();
    let fdms = Direct::new()?;
    let (engine, device) = open(&path, &clock)?;
    device.open_day()?;
    device.submit(&key_of("1")?, &sale("1")?)?;
    send_all(&device, &fdms)?;
    drop((engine, device));
    let backup = folder.path().join("backup.db");
    std::fs::copy(&path, &backup)?;

    let (engine, device) = open(&path, &clock)?;
    device.submit(&key_of("2")?, &sale("2")?)?;
    send_all(&device, &fdms)?;
    drop((engine, device));

    // The old copy signs number 2 again, and even a number 3, before it can
    // reach FDMS.
    let (engine, device) = open(&backup, &clock)?;
    device.submit(&key_of("a")?, &sale("a")?)?;
    device.submit(&key_of("b")?, &sale("b")?)?;
    let refused = device.send_next(&fdms);
    assert!(
        matches!(refused, Err(EngineError::Blocked(_))),
        "{refused:?}"
    );
    assert_eq!(received(&fdms), [1, 2]);
    drop((engine, device));
    // It stays blocked, with or without a connection.
    let (_engine, device) = open(&backup, &clock)?;
    let submitted = device.submit(&key_of("c")?, &sale("c")?);
    assert!(matches!(submitted, Err(EngineError::Blocked(_))));

    // The newest copy carries on.
    let (_engine, device) = open(&path, &clock)?;
    device.submit(&key_of("3")?, &sale("3")?)?;
    send_all(&device, &fdms)?;
    assert_eq!(received(&fdms), [1, 2, 3]);
    Ok(())
}
