//! Issuing receipts and opening days.

use std::sync::Arc;
use std::thread;

use tela_fiscal_core::*;

use super::support::*;
use crate::*;

#[test]
fn receipts_are_numbered_chained_and_queued() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let (_engine, device) = open(&folder.database(), &clock)?;
    let day = device.open_day()?;
    assert_eq!(day.opened_at.to_string(), "2026-12-30T08:00:00");
    clock.advance(5);
    let first = device.submit(&key_of("a")?, &sale("INV-1")?)?;
    let second = device.submit(&key_of("b")?, &sale("INV-2")?)?;

    assert_eq!((first.global_no.get(), first.counter.get()), (1, 1));
    assert_eq!((second.global_no.get(), second.counter.get()), (2, 2));
    assert_eq!(first.date.to_string(), "2026-12-30T08:00:05");
    // The same second, so it is dated one on.
    assert_eq!(second.date.to_string(), "2026-12-30T08:00:06");
    assert_eq!(second.total.to_string(), "11.55");

    // What the second one signed, written out by hand.
    let fields = ReceiptFields {
        device_id: device_id()?,
        receipt_type: ReceiptType::FiscalInvoice,
        currency: "USD".parse()?,
        global_no: second.global_no,
        date: second.date,
        total: Cents::new(1155),
        taxes: ReceiptTaxes::new(vec![ReceiptTax {
            tax_id: TaxId::new(3)?,
            tax_code: None,
            tax_percent: Some("15.5".parse()?),
            tax_amount: Cents::new(155),
            sales_amount_with_tax: Cents::new(1155),
        }])?,
        previous: ChainLink::After(first.hash),
    };
    assert_eq!(second.hash, fields.hash());
    let code = second.verification_code.compact();
    let expected = format!("https://fdmstest.zimra.co.zw/0000000321301220260000000002{code}");
    assert_eq!(second.qr_url, expected);

    assert_eq!(column(&folder.database(), QUEUE)?, ["1:open", "1:1", "1:2"]);
    assert_eq!(
        column(
            &folder.database(),
            "SELECT counter || '=' || value_cents FROM counters ORDER BY counter"
        )?,
        [
            "BALANCEBYMONEYTYPE USD CASH=2310",
            "SALEBYTAX USD 3 15.50=2310",
            "SALETAXBYTAX USD 3 15.50=310",
        ]
    );
    Ok(())
}

#[test]
fn the_saved_requests_have_the_fields_fdms_lists() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let (_engine, device) = open(&folder.database(), &clock)?;
    device.open_day()?;
    let mut invoice = sale("INV-1")?;
    invoice.lines.push(line("Milk", 1, "2")?);
    invoice.payments[0].amount = "13.55".parse()?;
    invoice.buyer = Some(Buyer {
        name: "Buyer".parse()?,
        tin: "0987654321".parse()?,
    });
    device.submit(&key_of("a")?, &invoice)?;
    device.submit(&key_of("b")?, &credit("CN-1", 1, "-1.05")?)?;

    let path = folder.database();
    assert_eq!(
        column(&path, "SELECT open_request FROM fiscal_days")?,
        [r#"{"fiscalDayNo":1,"fiscalDayOpened":"2026-12-30T08:00:00"}"#]
    );
    let requests = column(&path, "SELECT request FROM receipts ORDER BY global_no")?;
    let before_signature = |i: usize| -> Result<String> {
        let request = requests.get(i).ok_or("missing")?;
        let (start, _) = request
            .split_once(r#""receiptDeviceSignature""#)
            .ok_or("cut")?;
        Ok(start.to_owned())
    };
    assert_eq!(
        before_signature(0)?,
        concat!(
            r#"{"receipt":{"receiptType":"FiscalInvoice","receiptCurrency":"USD","#,
            r#""receiptCounter":1,"receiptGlobalNo":1,"invoiceNo":"INV-1","#,
            r#""buyerData":{"buyerRegisterName":"Buyer","buyerTIN":"0987654321"},"#,
            r#""receiptDate":"2026-12-30T08:00:01","receiptLinesTaxInclusive":true,"#,
            r#""receiptLines":[{"receiptLineType":"Sale","receiptLineNo":1,"#,
            r#""receiptLineHSCode":"12345678","receiptLineName":"Bread","#,
            r#""receiptLinePrice":11.550000,"receiptLineQuantity":1.000000,"#,
            r#""receiptLineTotal":11.55,"taxPercent":15.50,"taxID":3},"#,
            r#"{"receiptLineType":"Sale","receiptLineNo":2,"receiptLineHSCode":"12345678","#,
            r#""receiptLineName":"Milk","receiptLinePrice":2.000000,"#,
            r#""receiptLineQuantity":1.000000,"receiptLineTotal":2.00,"taxID":1}],"#,
            r#""receiptTaxes":[{"taxID":1,"taxAmount":0.00,"salesAmountWithTax":2.00},"#,
            r#"{"taxPercent":15.50,"taxID":3,"taxAmount":1.55,"salesAmountWithTax":11.55}],"#,
            r#""receiptPayments":[{"moneyTypeCode":"Cash","paymentAmount":13.55}],"#,
            r#""receiptTotal":13.55,"#,
        )
    );
    let note = before_signature(1)?;
    for part in [
        r#""receiptType":"CreditNote""#,
        r#""receiptNotes":"Returned""#,
        r#""creditDebitNote":{"deviceID":321,"receiptGlobalNo":1,"fiscalDayNo":1}"#,
        r#""receiptTotal":-1.05"#,
    ] {
        assert!(note.contains(part), "{part} in {note}");
    }
    Ok(())
}

#[test]
fn a_repeated_key_returns_the_same_receipt() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let (engine, device) = open(&folder.database(), &clock)?;
    device.open_day()?;
    let key = key_of("a")?;
    let first = device.submit(&key, &sale("INV-1")?)?;
    clock.advance(3600);
    assert_eq!(device.submit(&key, &sale("INV-1")?)?, first);
    assert_eq!(device.receipt(first.global_no)?.as_ref(), Some(&first));
    assert!(matches!(
        device.submit(&key, &sale("INV-2")?),
        Err(EngineError::KeyReused)
    ));
    // Upper and lower case are different keys.
    assert_eq!(
        device
            .submit(&key_of("A")?, &sale("INV-2")?)?
            .global_no
            .get(),
        2
    );

    drop((engine, device));
    let (_engine, device) = open(&folder.database(), &clock)?;
    assert_eq!(device.submit(&key, &sale("INV-1")?)?, first);
    for bad in ["", "a b", "é", &"x".repeat(256)] {
        assert!(bad.parse::<IdempotencyKey>().is_err(), "{bad:?}");
    }
    Ok(())
}

/// Saved in every database, so an upgrade must not change it.
#[test]
fn a_fingerprint_stays_the_same_between_versions() -> Result {
    assert_eq!(
        credit("CN-1", 7, "-1.05")?.fingerprint()?,
        "7d574c45d4c81320a7b734e3e8aa01767ee225718ad1a356777b67947ea71b42"
    );
    Ok(())
}

#[test]
fn a_refused_receipt_uses_no_number_and_no_key() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let (engine, device) = open(&folder.database(), &clock)?;
    let key = key_of("a")?;
    let submit = |new: &NewReceipt| device.submit(&key, new);
    assert!(matches!(
        submit(&sale("INV-1")?),
        Err(EngineError::NoOpenDay)
    ));
    device.open_day()?;
    assert!(matches!(
        device.open_day(),
        Err(EngineError::DayAlreadyOpen)
    ));
    device.submit(&key_of("first")?, &sale("INV-0")?)?;

    let mut wrong = sale("INV-1")?;
    wrong.payments[0].amount = "11.54".parse()?;
    assert!(matches!(submit(&wrong), Err(EngineError::Refused(_))));
    assert!(matches!(
        submit(&sale("INV-0")?),
        Err(EngineError::InvoiceNoUsed(_))
    ));
    assert!(matches!(
        submit(&credit("CN-1", 9, "-1.00")?),
        Err(EngineError::OriginalNotFound(_))
    ));
    clock.advance(-61);
    assert!(matches!(
        submit(&sale("INV-1")?),
        Err(EngineError::ClockBehind(_))
    ));
    clock.advance(61);

    let broken = engine.device(device_id()?, Arc::new(TestSigner { fail: true }))?;
    assert!(matches!(
        broken.submit(&key, &sale("INV-1")?),
        Err(EngineError::Sign(_))
    ));
    let device = engine.device(device_id()?, signer())?;
    let next = device.submit(&key, &sale("INV-1")?)?;
    assert_eq!((next.global_no.get(), next.counter.get()), (2, 2));
    assert_eq!(column(&folder.database(), QUEUE)?, ["1:open", "1:1", "1:2"]);
    Ok(())
}

#[test]
fn notes_can_only_take_back_what_is_left() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let (_engine, device) = open(&folder.database(), &clock)?;
    device.open_day()?;
    device.submit(&key_of("1")?, &sale("INV-1")?)?;
    device.submit(&key_of("2")?, &credit("CN-1", 1, "-10.00")?)?;
    let refused = device.submit(&key_of("3")?, &credit("CN-2", 1, "-1.56")?);
    let Err(EngineError::Refused(problems)) = refused else {
        return Err("accepted".into());
    };
    let remaining = Cents::new(155);
    assert_eq!(problems.as_slice(), [Problem::CreditTooLarge { remaining }]);
    device.submit(&key_of("3")?, &credit("CN-2", 1, "-1.55")?)?;
    assert!(matches!(
        device.submit(&key_of("4")?, &credit("CN-3", 2, "-1.00")?),
        Err(EngineError::OriginalIsNote(_))
    ));
    Ok(())
}

#[test]
fn config_changes_that_matter_stop_receipts() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let (_engine, device) = open(&folder.database(), &clock)?;
    device.open_day()?;
    device.save_config(&CONFIG.replace(r#""vatNumber": "123456789","#, ""))?;
    let submit = |no: &str| device.submit(&key_of(no)?, &sale(no)?).map_err(Into::into);
    let error = |result: Result<SavedReceipt>| -> Result<String> {
        Ok(result.err().ok_or("accepted")?.to_string())
    };
    assert!(error(submit("1"))?.contains("VAT status"));
    device.save_config(&CONFIG.replace("2027-12-30T17:15:40", "2026-12-30T07:00:00.123"))?;
    assert!(error(submit("1"))?.contains("certificate has expired"));
    device.save_config(CONFIG)?;
    submit("1")?;

    // Fetched again with nothing new in it, so it isn't saved again.
    device.save_config(&CONFIG.replace("00000004", "00000005"))?;
    let saved = column(&folder.database(), "SELECT response FROM config_history")?;
    assert_eq!(saved.len(), 4);
    // A new address is saved, though Tela itself has no use for it (§9).
    device.save_config(&CONFIG.replace(r#""street": "First""#, r#""street": "Second""#))?;
    let saved = column(&folder.database(), "SELECT response FROM config_history")?;
    assert_eq!(saved.len(), 5);

    let offline = CONFIG.replace("Online", "Offline");
    assert!(matches!(
        device.save_config(&offline),
        Err(EngineError::Config(ConfigError::Mode(_)))
    ));
    let bad = CONFIG.replace("15.5", "15.555");
    assert!(matches!(
        device.save_config(&bad),
        Err(EngineError::Config(ConfigError::Unreadable(_)))
    ));
    Ok(())
}

#[test]
fn a_day_keeps_the_config_it_was_opened_with() -> Result {
    let folder = Folder::new()?;
    let (_engine, device) = open(&folder.database(), &TestClock::new())?;
    let in_use = device.config_in_use()?;
    assert_eq!(in_use.day_no, None);
    let names: Vec<_> = in_use.config.taxes.iter().map(|it| &it.name).collect();
    assert_eq!(
        names,
        ["Exempt", "Zero", "VAT"]
            .map(|it| Some(it.to_owned()))
            .each_ref()
    );
    device.open_day()?;

    // New rates and a new address arrive while the day is open.
    let newer = CONFIG.replace("15.5", "16").replace("First", "Second");
    device.save_config(&newer)?;
    let in_use = device.config_in_use()?;
    assert_eq!(in_use.day_no, Some(FiscalDayNo::FIRST));
    assert_eq!(in_use.config, DeviceConfig::from_response(CONFIG)?);
    // The rate it reports is the one that a receipt gets.
    let receipt = device.submit(&key_of("a")?, &sale("INV-1")?)?;
    let used = receipt.taxes.lines().first().ok_or("no tax")?;
    let listed = in_use
        .config
        .taxes
        .iter()
        .find(|it| it.tax.id == used.tax_id);
    assert_eq!(listed.map(|it| it.tax.percent), Some(used.tax_percent));

    column(
        &folder.database(),
        "UPDATE fiscal_days SET state = 'closed'",
    )?;
    let in_use = device.config_in_use()?;
    assert_eq!(in_use.day_no, None);
    assert_eq!(in_use.config, DeviceConfig::from_response(&newer)?);
    Ok(())
}

#[test]
fn details_for_printing_never_stop_a_config() -> Result {
    let odd = CONFIG
        .replace(
            r#""taxPayerName": "Example Traders""#,
            r#""taxPayerName": 7"#,
        )
        .replace(r#""deviceBranchName": "Example Traders","#, "")
        .replace(r#""street": "First""#, r#""street": " ""#)
        .replace(r#""taxName": "VAT""#, r#""taxName": null"#)
        .replace(
            r#""deviceSerialNo""#,
            r#""deviceBranchContacts": null, "deviceSerialNo""#,
        );
    let config = DeviceConfig::from_response(&odd)?;
    let seller = &config.seller;
    assert_eq!((&seller.name, &seller.branch_name), (&None, &None));
    assert_eq!((&seller.address.street, &seller.phone_no), (&None, &None));
    assert_eq!(seller.address.city.as_deref(), Some("Harare"));
    assert_eq!(config.taxes.last().map(|it| it.name.clone()), Some(None));
    assert_eq!(config.fiscal, DeviceConfig::from_response(CONFIG)?.fiscal);
    let odd = CONFIG.replace(
        r#"{"province": "Harare", "street": "First", "houseNo": "1", "city": "Harare"}"#,
        "[]",
    );
    assert_eq!(DeviceConfig::from_response(&odd)?.seller.address.city, None);
    Ok(())
}

#[test]
fn numbering_continues_from_an_earlier_system() -> Result {
    let folder = Folder::new()?;
    let engine = Engine::open_with_clock(folder.database(), TestClock::new())?;
    let last = LastNumbers {
        day_no: Some(FiscalDayNo::new(83)?),
        global_no: Some(ReceiptGlobalNo::new(431)?),
    };
    engine.add_device(device_id()?, last)?;
    assert!(matches!(
        engine.add_device(device_id()?, last),
        Err(EngineError::DeviceExists(_))
    ));
    let device = engine.device(device_id()?, signer())?;
    assert!(matches!(device.open_day(), Err(EngineError::NoConfig)));
    device.save_config(CONFIG)?;
    assert_eq!(device.open_day()?.day_no.get(), 84);
    let receipt = device.submit(&key_of("a")?, &sale("INV-1")?)?;
    assert_eq!((receipt.global_no.get(), receipt.counter.get()), (432, 1));
    Ok(())
}

#[test]
fn tills_sharing_an_engine_get_different_numbers() -> Result {
    let folder = Folder::new()?;
    let clock = TestClock::new();
    let (engine, device) = open(&folder.database(), &clock)?;
    device.open_day()?;
    // Far enough on that no receipt has to be dated ahead of the clock.
    clock.advance(3600);
    let numbers = thread::scope(|scope| {
        let tills: Vec<_> = (0..4)
            .map(|till| {
                let device = &device;
                scope.spawn(move || {
                    (0..5)
                        .map(|n| {
                            let no = format!("{till}-{n}");
                            let saved = device.submit(
                                &key_of(&no).map_err(|e| e.to_string())?,
                                &sale(&no).map_err(|e| e.to_string())?,
                            );
                            Ok(saved.map_err(|e| e.to_string())?.global_no.get())
                        })
                        .collect::<std::result::Result<Vec<_>, String>>()
                })
            })
            .collect();
        let mut numbers = Vec::new();
        for till in tills {
            numbers.extend(till.join().map_err(|_| "a till panicked")??);
        }
        Ok::<_, Box<dyn std::error::Error>>(numbers)
    })?;
    let mut sorted = numbers;
    sorted.sort_unstable();
    assert_eq!(sorted, (1..=20).collect::<Vec<_>>());
    // Taking the device over again recomputes the whole chain.
    engine.device(device_id()?, signer())?;
    Ok(())
}
