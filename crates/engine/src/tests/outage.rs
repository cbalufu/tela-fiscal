//! Hours without a connection, on a device in online mode (section 7.2 of
//! DESIGN.md).

use fake_fdms::Fault;

use super::support::*;
use crate::*;

/// Nothing gets through.
struct Down;

impl Fdms for Down {
    fn call(&self, _: &FdmsRequest<'_>) -> std::result::Result<FdmsAnswer, String> {
        Err("no route to host".to_owned())
    }
}

fn no_answer<T>(result: std::result::Result<T, EngineError>) -> bool {
    matches!(result, Err(EngineError::NoAnswer(_)))
}

/// The numbers that FDMS has, if it found nothing wrong with any of them.
fn clean(fdms: &Direct) -> Option<Vec<u32>> {
    let receipts = fdms.0.receipts();
    let fine = receipts.iter().all(|receipt| receipt.problems.is_empty());
    fine.then(|| receipts.iter().map(|receipt| receipt.global_no).collect())
}

#[test]
fn a_whole_day_without_a_connection_is_sent_afterwards() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let fdms = Direct::new()?;
    let (mut engine, mut device) = open(&folder.database(), &clock)?;
    device.open_day()?;
    // One every ten minutes, for 23 hours and 20 minutes.
    for no in 1..=140_u32 {
        clock.advance(600);
        if no == 70 {
            // The power goes too.
            drop((engine, device));
            (engine, device) = open(&folder.database(), &clock)?;
        }
        let new = if no % 20 == 0 {
            credit(&no.to_string(), no - 1, "-1.55")?
        } else {
            sale(&no.to_string())?
        };
        device.submit(&key_of(&no.to_string())?, &new)?;
        assert!(no_answer(device.send_next(&Down)));
    }
    assert_eq!(device.standing()?.waiting, 141);
    assert!(no_answer(device.close_day(&Down)));

    // The connection comes back, and isn't good yet.
    for fault in [Fault::AnswerLost, Fault::ServerError, Fault::Lost] {
        fdms.0.fail_after(30, fault);
    }
    clock.advance(3600);
    send_all(&device, &fdms)?;
    assert_eq!(clean(&fdms), Some((1..=140).collect()));
    assert!(matches!(close(&device, &fdms)?, Closing::Closed(_)));
    drop(engine);
    Ok(())
}

#[test]
fn an_outage_longer_than_a_day_may_last_stops_sales_until_it_is_over() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let fdms = Direct::new()?;
    let (_engine, device) = open(&folder.database(), &clock)?;
    let first = device.open_day()?.day_no;
    clock.advance(24 * 3600);
    device.submit(&key_of("1")?, &sale("1")?)?;
    clock.advance(1);
    // §9 forbids receipts now. The day can't be closed either, because §2.2
    // wants a connection for that, and no other can open before it is.
    let refused = device.submit(&key_of("2")?, &sale("2")?);
    assert!(
        matches!(refused, Err(EngineError::Refused(_))),
        "{refused:?}"
    );
    assert!(no_answer(device.close_day(&Down)));
    assert!(matches!(
        device.open_day(),
        Err(EngineError::DayAlreadyOpen)
    ));

    // Two days later. Nothing is lost, and the shop carries on.
    clock.advance(48 * 3600);
    send_all(&device, &fdms)?;
    assert_eq!(close(&device, &fdms)?, Closing::Closed(first));
    device.open_day()?;
    clock.advance(1);
    let second = device.submit(&key_of("2")?, &sale("2")?)?;
    assert_eq!((second.global_no.get(), second.counter.get()), (2, 1));
    send_all(&device, &fdms)?;
    assert_eq!(clean(&fdms), Some(vec![1, 2]));
    Ok(())
}
