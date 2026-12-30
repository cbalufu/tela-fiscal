//! Rules and properties that no published sample covers.

#![allow(clippy::arithmetic_side_effects)]
use std::error::Error;
use std::sync::OnceLock;

use getrandom::SysRng;
use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::ecdsa::signature::{Keypair, SignatureEncoding, Signer as _, Verifier};
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::EncodePublicKey;
use proptest::prelude::*;
use rsa::pkcs1v15::SigningKey as RsaSigningKey;
use rsa::rand_core::UnwrapErr;
use sha2::Sha256;
use tela_fiscal_core::*;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn tax(
    id: u32,
    code: Option<&str>,
    percent: Option<u32>,
    amount: i64,
    sales: i64,
) -> Result<ReceiptTax> {
    Ok(ReceiptTax {
        tax_id: TaxId::new(id)?,
        tax_code: code.map(str::parse).transpose()?,
        tax_percent: percent.map(TaxPercent::from_hundredths).transpose()?,
        tax_amount: Cents::new(amount),
        sales_amount_with_tax: Cents::new(sales),
    })
}

const fn paid(money_type: MoneyType, cents: i64) -> Payment {
    Payment {
        money_type,
        amount: Cents::new(cents),
    }
}

fn receipt(taxes: ReceiptTaxes, previous: ChainLink) -> Result<ReceiptFields> {
    Ok(ReceiptFields {
        device_id: DeviceId::new(321)?,
        receipt_type: ReceiptType::FiscalInvoice,
        currency: "USD".parse()?,
        global_no: ReceiptGlobalNo::FIRST,
        date: "2026-12-30T07:05:09".parse()?,
        total: Cents::new(1),
        taxes,
        previous,
    })
}

// --- Values -------------------------------------------------------------

#[test]
fn values_that_would_sign_ambiguously_are_refused() {
    for bad in [
        "",
        "-",
        ".5",
        "1.",
        "1.234",
        "+1",
        " 1",
        "1e2",
        "1,00",
        "--1",
        "1.-1",
        "1.+1",
        "92233720368547758.08",
    ] {
        assert!(bad.parse::<Cents>().is_err(), "amount {bad:?}");
    }
    for bad in ["-1", "1000", "999.999", "15%"] {
        assert!(bad.parse::<TaxPercent>().is_err(), "percent {bad:?}");
    }
    for bad in ["usd", "US", "USDT", "U D", "ÜS"] {
        assert!(bad.parse::<Currency>().is_err(), "currency {bad:?}");
    }
    for bad in ["", "a", "ABCD", "É", "A "] {
        assert!(bad.parse::<TaxCode>().is_err(), "tax code {bad:?}");
    }
    for bad in [
        "2026-12-30 07:05:09",
        "2026-12-30T7:05:09",
        "2026-12-30T07:05",
        "2026-12-30T07:05:09Z",
        "2026-12-30T07:05:09.5",
        "2026-12-30T07:05:60",
        "2026-02-29T00:00:00",
        "2026-12-30T24:00:00",
    ] {
        assert!(bad.parse::<LocalDateTime>().is_err(), "date {bad:?}");
    }
    for bad in [
        "2026-2-01",
        "2026-02-30",
        "26-02-01",
        "+2026-02-01",
        "12026-02-01",
    ] {
        assert!(bad.parse::<LocalDate>().is_err(), "date {bad:?}");
    }
    assert!("AAAA".parse::<FiscalHash>().is_err());
    assert!(DeviceId::new(0).is_err());
    assert!(ReceiptGlobalNo::new(0).is_err());
    assert!(DeviceId::new(2_147_483_648).is_err());
}

#[test]
fn numbering_stops_rather_than_wraps() -> Result {
    assert_eq!(
        ReceiptGlobalNo::FIRST.next(),
        Some(ReceiptGlobalNo::new(2)?)
    );
    assert_eq!(ReceiptGlobalNo::new(2_147_483_647)?.next(), None);
    Ok(())
}

#[test]
fn percentages_always_have_two_decimals() -> Result {
    for (input, signed) in [
        ("15", "15.00"),
        ("14.5", "14.50"),
        ("0", "0.00"),
        ("15.25", "15.25"),
    ] {
        assert_eq!(input.parse::<TaxPercent>()?.to_string(), signed);
    }
    Ok(())
}

#[test]
fn amounts_and_names_are_written_as_fdms_reads_them() -> Result {
    assert_eq!("-1.25".parse::<Price>()?.to_string(), "-1.250000");
    assert_eq!("-0.000001".parse::<Price>()?.to_string(), "-0.000001");
    assert_eq!("0.555".parse::<Quantity>()?.to_string(), "0.555000");
    for name in [
        "Cash",
        "Card",
        "MobileWallet",
        "Coupon",
        "Credit",
        "BankTransfer",
        "Other",
    ] {
        assert_eq!(name.parse::<MoneyType>()?.fdms_name(), name);
    }
    for name in ["FiscalInvoice", "CreditNote", "DebitNote"] {
        assert_eq!(name.parse::<ReceiptType>()?.fdms_name(), name);
    }
    assert!("CASH".parse::<MoneyType>().is_err());
    assert!("Invoice".parse::<ReceiptType>().is_err());
    assert!("x".repeat(201).parse::<BuyerName>().is_err());
    Ok(())
}

// --- Dates --------------------------------------------------------------

#[test]
fn each_receipt_is_dated_after_the_last() -> Result {
    let last: LocalDateTime = "2026-12-31T23:59:59".parse()?;
    let cases = [
        // The clock has moved on, so it is used as it is.
        ("2027-01-01T00:00:00", "2027-01-01T00:00:00"),
        ("2027-01-01T08:30:00", "2027-01-01T08:30:00"),
        // The same second, and as far back as is still allowed.
        ("2026-12-31T23:59:59", "2027-01-01T00:00:00"),
        ("2026-12-31T23:59:00", "2027-01-01T00:00:00"),
    ];
    for (now, expected) in cases {
        assert_eq!(
            receipt_date(now.parse()?, Some(last)),
            Ok(expected.parse()?),
            "{now}"
        );
    }

    let now = "2026-12-31T23:58:59".parse()?;
    assert_eq!(
        receipt_date(now, Some(last)),
        Err(ClockBehind {
            now,
            previous: last
        })
    );
    assert_eq!(receipt_date(now, None), Ok(now));

    let end_of_time = "9999-12-31T23:59:59".parse()?;
    assert!(receipt_date(end_of_time, Some(end_of_time)).is_err());
    Ok(())
}

#[test]
fn zimbabwe_is_two_hours_ahead_of_utc() {
    let at = |seconds| LocalDateTime::in_zimbabwe(seconds).map(|at| at.to_string());
    assert_eq!(at(0).as_deref(), Some("1970-01-01T02:00:00"));
    // Late on 30 December in UTC is already the 31st in Harare.
    assert_eq!(at(1_798_668_000).as_deref(), Some("2026-12-31T00:00:00"));
    assert_eq!(at(i64::MAX), None);
}

// --- Receipts -----------------------------------------------------------

#[test]
fn first_receipt_of_a_day_signs_no_previous_hash() -> Result {
    let taxes = ReceiptTaxes::new(vec![tax(1, None, Some(1500), 0, 1)?])?;
    let first = receipt(taxes.clone(), ChainLink::FirstOfDay)?;
    assert_eq!(
        first.signing_string(),
        "321FISCALINVOICEUSD12026-12-30T07:05:09115.0001"
    );

    let second = receipt(taxes, ChainLink::After(first.hash()))?;
    assert_eq!(
        second.signing_string(),
        format!("{}{}", first.signing_string(), first.hash())
    );
    Ok(())
}

#[test]
fn exempt_and_zero_rated_sign_differently() -> Result {
    let exempt = ReceiptTaxes::new(vec![tax(1, None, None, 0, 1)?])?;
    let zero = ReceiptTaxes::new(vec![tax(1, None, Some(0), 0, 1)?])?;
    let exempt = receipt(exempt, ChainLink::FirstOfDay)?.signing_string();
    let zero = receipt(zero, ChainLink::FirstOfDay)?.signing_string();
    assert_eq!(zero.replace("0.00", ""), exempt);
    Ok(())
}

#[test]
fn tax_lines_without_one_order_are_refused() -> Result {
    assert_eq!(ReceiptTaxes::new(vec![]), Err(TaxLinesError::Empty));
    let twice = vec![
        tax(3, Some("C"), Some(1500), 1, 10)?,
        tax(3, Some("C"), Some(1500), 2, 20)?,
    ];
    assert_eq!(
        ReceiptTaxes::new(twice),
        Err(TaxLinesError::Duplicate {
            tax_id: TaxId::new(3)?
        })
    );
    Ok(())
}

#[test]
fn tax_lines_sort_by_id_then_code_with_no_code_first() -> Result {
    let sorted = ReceiptTaxes::new(vec![
        tax(10, None, None, 0, 1)?,
        tax(2, Some("B"), None, 0, 2)?,
        tax(2, Some("AB"), None, 0, 3)?,
        tax(2, None, None, 0, 4)?,
        tax(2, Some("A"), None, 0, 5)?,
    ])?;
    let order: Vec<_> = sorted
        .lines()
        .iter()
        .map(|t| t.sales_amount_with_tax.get())
        .collect();
    assert_eq!(order, [4, 5, 3, 2, 1]);
    Ok(())
}

// --- Counters and days --------------------------------------------------

/// Two currencies, two taxes, cash and card, one of each receipt type.
fn busy_day() -> Result<FiscalDay> {
    let (usd, zwg) = ("USD".parse()?, "ZWG".parse()?);
    let mut counters = DayCounters::new();
    let taxes = ReceiptTaxes::new(vec![
        tax(3, None, Some(1450), 127, 1000)?,
        tax(1, None, None, 0, 500)?,
    ])?;
    let payments = [paid(MoneyType::Card, 600), paid(MoneyType::Cash, 900)];
    counters.add_receipt(ReceiptType::FiscalInvoice, zwg, &taxes, &payments)?;
    counters.add_receipt(ReceiptType::FiscalInvoice, usd, &taxes, &payments)?;
    let taxes = ReceiptTaxes::new(vec![tax(3, None, Some(1450), -13, -100)?])?;
    counters.add_receipt(
        ReceiptType::CreditNote,
        usd,
        &taxes,
        &[paid(MoneyType::Cash, -100)],
    )?;
    let taxes = ReceiptTaxes::new(vec![tax(3, None, Some(1450), 25, 200)?])?;
    counters.add_receipt(
        ReceiptType::DebitNote,
        usd,
        &taxes,
        &[paid(MoneyType::BankTransfer, 200)],
    )?;
    Ok(FiscalDay {
        device_id: DeviceId::new(321)?,
        day_no: FiscalDayNo::new(84)?,
        opened_on: "2026-12-30".parse()?,
        counters,
    })
}

#[test]
fn a_day_signs_its_counters_in_the_written_order() -> Result {
    assert_eq!(
        busy_day()?.signing_string(),
        [
            "321842026-12-30",
            "SALEBYTAXUSD500",
            "SALEBYTAXUSD14.501000",
            "SALEBYTAXZWG500",
            "SALEBYTAXZWG14.501000",
            "SALETAXBYTAXUSD14.50127",
            "SALETAXBYTAXZWG14.50127",
            "CREDITNOTEBYTAXUSD14.50-100",
            "CREDITNOTETAXBYTAXUSD14.50-13",
            "DEBITNOTEBYTAXUSD14.50200",
            "DEBITNOTETAXBYTAXUSD14.5025",
            "BALANCEBYMONEYTYPEUSDCASH800",
            "BALANCEBYMONEYTYPEUSDCARD600",
            "BALANCEBYMONEYTYPEUSDBANKTRANSFER200",
            "BALANCEBYMONEYTYPEZWGCASH900",
            "BALANCEBYMONEYTYPEZWGCARD600",
        ]
        .concat()
    );
    Ok(())
}

#[test]
fn a_receipt_that_does_not_balance_counts_nothing() -> Result {
    let usd = "USD".parse()?;
    let taxes = ReceiptTaxes::new(vec![tax(1, None, Some(1500), 13, 100)?])?;
    let huge = ReceiptTaxes::new(vec![tax(1, None, Some(1500), 0, i64::MAX)?])?;
    let mut counters = busy_day()?.counters;
    let before = counters.clone();
    let invoice = ReceiptType::FiscalInvoice;

    let refused = [
        (
            counters.add_receipt(invoice, usd, &taxes, &[]),
            CounterError::NoPayments,
        ),
        (
            counters.add_receipt(invoice, usd, &taxes, &[paid(MoneyType::Cash, 99)]),
            CounterError::PaymentsDoNotMatchTaxes {
                paid: Cents::new(99),
                taxed: Cents::new(100),
            },
        ),
        (
            counters.add_receipt(
                invoice,
                usd,
                &taxes,
                &[paid(MoneyType::Cash, 101), paid(MoneyType::Card, -1)],
            ),
            CounterError::WrongSign,
        ),
        (
            counters.add_receipt(
                ReceiptType::CreditNote,
                usd,
                &taxes,
                &[paid(MoneyType::Cash, 100)],
            ),
            CounterError::WrongSign,
        ),
        (
            counters.add_receipt(invoice, usd, &huge, &[paid(MoneyType::Cash, i64::MAX)]),
            CounterError::Overflow,
        ),
    ];
    for (result, expected) in refused {
        assert_eq!(result, Err(expected));
    }
    assert_eq!(counters, before);
    Ok(())
}

// --- Signatures ---------------------------------------------------------

#[derive(Clone)]
enum TestKey {
    Ecdsa(SigningKey),
    Rsa(RsaSigningKey<Sha256>),
}

struct TestSigner {
    key: TestKey,
    claims: KeyAlgorithm,
    hashes_again: bool,
}

fn refused(error: impl ToString) -> SignError {
    SignError::KeyStore(error.to_string())
}

impl Signer for TestSigner {
    fn algorithm(&self) -> KeyAlgorithm {
        self.claims
    }

    fn public_key_der(&self) -> std::result::Result<Vec<u8>, SignError> {
        let der = match &self.key {
            TestKey::Ecdsa(key) => key.verifying_key().to_public_key_der(),
            TestKey::Rsa(key) => key.verifying_key().to_public_key_der(),
        };
        Ok(der.map_err(refused)?.into_vec())
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> std::result::Result<Signed, SignError> {
        match &self.key {
            TestKey::Ecdsa(key) => {
                let signature: Signature = if self.hashes_again {
                    key.sign(digest)
                } else {
                    key.sign_prehash(digest).map_err(refused)?
                };
                EcdsaSignature::from_raw(&signature.to_bytes()).map(Signed::EcdsaP256)
            }
            TestKey::Rsa(key) => {
                let signature = if self.hashes_again {
                    key.sign(digest)
                } else {
                    key.sign_prehash(digest).map_err(refused)?
                };
                RsaSignature::from_bytes(&signature.to_vec()).map(Signed::Rsa2048)
            }
        }
    }

    fn protection(&self) -> KeyProtection {
        KeyProtection::Software
    }
}

/// Making an RSA key is slow, so the tests share one.
fn rsa_key() -> Result<RsaSigningKey<Sha256>> {
    static KEY: OnceLock<Option<RsaSigningKey<Sha256>>> = OnceLock::new();
    let key = KEY.get_or_init(|| new_rsa_key(2048).ok()).clone();
    key.ok_or_else(|| "could not make an RSA key".into())
}

fn new_rsa_key(bits: usize) -> Result<RsaSigningKey<Sha256>> {
    let key = rsa::PrivateKey::new(&mut UnwrapErr(SysRng), bits)?;
    Ok(RsaSigningKey::new(key))
}

fn ecdsa_key() -> Result<SigningKey> {
    Ok(SigningKey::from_slice(&[7; 32])?)
}

fn signer(key: TestKey, hashes_again: bool) -> TestSigner {
    let claims = match key {
        TestKey::Ecdsa(_) => KeyAlgorithm::EcdsaP256,
        TestKey::Rsa(_) => KeyAlgorithm::Rsa2048,
    };
    TestSigner {
        key,
        claims,
        hashes_again,
    }
}

// In the next two, `verify` hashes the message itself, as FDMS does.

#[test]
fn an_ecdsa_signature_covers_the_signing_string_hashed_once() -> Result {
    let (day, key) = (busy_day()?, ecdsa_key()?);
    let signature = sign(&signer(TestKey::Ecdsa(key.clone()), false), &day.hash())?;
    let parsed = Signature::from_der(signature.as_bytes())?;
    key.verifying_key()
        .verify(day.signing_string().as_bytes(), &parsed)?;
    Ok(())
}

#[test]
fn an_rsa_signature_covers_the_signing_string_hashed_once() -> Result {
    let (day, key) = (busy_day()?, rsa_key()?);
    let signature = sign(&signer(TestKey::Rsa(key.clone()), false), &day.hash())?;
    assert_eq!(signature.as_bytes().len(), 256);
    let parsed = rsa::pkcs1v15::Signature::try_from(signature.as_bytes())?;
    key.verifying_key()
        .verify(day.signing_string().as_bytes(), &parsed)?;
    Ok(())
}

#[test]
fn a_signer_that_hashes_twice_is_caught() -> Result {
    let hash = busy_day()?.hash();
    for key in [TestKey::Ecdsa(ecdsa_key()?), TestKey::Rsa(rsa_key()?)] {
        assert_eq!(
            sign(&signer(key, true), &hash),
            Err(SignError::DoesNotVerify)
        );
    }
    Ok(())
}

#[test]
fn a_signer_that_misstates_its_key_is_caught() -> Result {
    let hash = busy_day()?.hash();
    let cases = [
        (TestKey::Ecdsa(ecdsa_key()?), KeyAlgorithm::Rsa2048),
        (TestKey::Rsa(rsa_key()?), KeyAlgorithm::EcdsaP256),
    ];
    for (key, claims) in cases {
        let mut signer = signer(key, false);
        signer.claims = claims;
        assert_eq!(sign(&signer, &hash), Err(SignError::WrongAlgorithm(claims)));
    }
    Ok(())
}

/// Any other key size makes a signature that FDMS would refuse.
#[test]
fn an_rsa_key_of_another_size_is_refused() -> Result {
    let signer = signer(TestKey::Rsa(new_rsa_key(1024)?), false);
    assert_eq!(
        sign(&signer, &busy_day()?.hash()),
        Err(SignError::Malformed)
    );
    Ok(())
}

#[test]
fn malformed_signatures_are_refused() {
    for length in [0, 255, 257] {
        assert_eq!(
            RsaSignature::from_bytes(&vec![1; length]),
            Err(SignError::Malformed)
        );
    }
    assert_eq!(
        EcdsaSignature::from_raw(&[1; 63]),
        Err(SignError::Malformed)
    );
    assert_eq!(
        EcdsaSignature::from_raw(&[0; 64]),
        Err(SignError::Malformed)
    );
    assert_eq!(
        EcdsaSignature::from_der(&[1; 64]),
        Err(SignError::Malformed)
    );
}

// --- Properties ---------------------------------------------------------

/// A random, valid receipt: type, currency, tax lines and payments.
fn any_receipt() -> impl Strategy<Value = (ReceiptType, Currency, Vec<ReceiptTax>, Vec<Payment>)> {
    let line = (
        0_u32..4,
        prop::option::of("[A-C]{1,2}"),
        0_i64..100_000,
        0_i64..15_000,
    );
    let types = prop::sample::select(vec![
        ReceiptType::FiscalInvoice,
        ReceiptType::CreditNote,
        ReceiptType::DebitNote,
    ]);
    let currency = prop::sample::select(vec!["USD", "ZWG", "ZAR"]);
    let money = prop::sample::subsequence(
        vec![
            MoneyType::Cash,
            MoneyType::Card,
            MoneyType::MobileWallet,
            MoneyType::Other,
        ],
        1..4,
    );
    (types, currency, prop::collection::vec(line, 1..6), money).prop_filter_map(
        "values are valid by construction",
        |(receipt_type, currency, mut lines, money)| {
            lines.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
            lines.dedup_by(|a, b| (a.0, &a.1) == (b.0, &b.1));
            let sign = if receipt_type == ReceiptType::CreditNote {
                -1
            } else {
                1
            };
            let percents = [None, Some(0), Some(1450), Some(1500)];
            let taxes = lines
                .iter()
                .map(|(id, code, sales, amount)| {
                    let percent = percents.get(usize::try_from(*id).ok()?)?;
                    tax(*id, code.as_deref(), *percent, amount * sign, sales * sign).ok()
                })
                .collect::<Option<Vec<_>>>()?;
            let total: i64 = lines.iter().map(|l| l.2).sum();
            let ways = i64::try_from(money.len()).ok()?;
            let mut payments: Vec<_> = money
                .iter()
                .map(|m| paid(*m, total / ways * sign))
                .collect();
            payments.push(paid(MoneyType::Coupon, total % ways * sign));
            Some((receipt_type, currency.parse().ok()?, taxes, payments))
        },
    )
}

proptest! {
    #[test]
    fn amounts_survive_a_round_trip(cents: i64) {
        prop_assert_eq!(Cents::new(cents).to_string().parse(), Ok(Cents::new(cents)));
    }

    #[test]
    fn percents_survive_a_round_trip(value in 0..=TaxPercent::MAX_HUNDREDTHS) {
        let percent = TaxPercent::from_hundredths(value);
        prop_assert!(percent.is_ok());
        prop_assert_eq!(percent.clone().map(|p| p.to_string()).unwrap_or_default().parse(), percent);
    }

    #[test]
    fn parsing_never_panics(text in "\\PC{0,24}") {
        let _ = text.parse::<Cents>();
        let _ = text.parse::<TaxPercent>();
        let _ = text.parse::<Currency>();
        let _ = text.parse::<LocalDateTime>();
        let _ = text.parse::<FiscalHash>();
        let _ = text.parse::<DeviceSignature>();
    }

    #[test]
    fn the_order_tax_lines_arrive_in_never_changes_the_hash(
        (lines, shuffled) in any_receipt()
            .prop_flat_map(|r| (Just(r.2.clone()), Just(r.2).prop_shuffle()))
    ) {
        prop_assert_eq!(ReceiptTaxes::new(lines), ReceiptTaxes::new(shuffled));
    }

    #[test]
    fn counters_agree_with_the_receipts_in_any_order(
        (receipts, shuffled) in prop::collection::vec(any_receipt(), 0..12)
            .prop_flat_map(|r| (Just(r.clone()), Just(r).prop_shuffle()))
    ) {
        let count = |receipts: &[(ReceiptType, Currency, Vec<ReceiptTax>, Vec<Payment>)]| {
            let mut counters = DayCounters::new();
            for (receipt_type, currency, taxes, payments) in receipts {
                let taxes = ReceiptTaxes::new(taxes.clone()).map_err(|e| e.to_string())?;
                counters.add_receipt(*receipt_type, *currency, &taxes, payments).map_err(|e| e.to_string())?;
            }
            Ok::<_, String>(counters)
        };
        let counters = count(&receipts).map_err(TestCaseError::fail)?;
        prop_assert_eq!(&counters, &count(&shuffled).map_err(TestCaseError::fail)?);

        for code in ["USD", "ZWG", "ZAR"] {
            let (mut sales, mut tax, mut balance) = (0, 0, 0);
            for (key, value) in counters.non_zero() {
                prop_assert_ne!(value, Cents::ZERO);
                match key {
                    CounterKey::ByTax { counter, currency, .. } if currency.as_str() == code => match counter {
                        TaxCounter::SaleByTax | TaxCounter::CreditNoteByTax | TaxCounter::DebitNoteByTax => sales += value.get(),
                        _ => tax += value.get(),
                    },
                    CounterKey::Balance { currency, .. } if currency.as_str() == code => balance += value.get(),
                    _ => {}
                }
            }
            let of_currency = || receipts.iter().filter(|r| r.1.as_str() == code);
            let expected_sales: i64 = of_currency().flat_map(|r| &r.2).map(|t| t.sales_amount_with_tax.get()).sum();
            let expected_tax: i64 = of_currency().flat_map(|r| &r.2).map(|t| t.tax_amount.get()).sum();
            prop_assert_eq!((sales, tax, balance), (expected_sales, expected_tax, expected_sales));
        }
    }

    #[test]
    fn signatures_survive_conversion_between_encodings(seed in 1_u8..=255, digest: [u8; 32]) {
        let key = SigningKey::from_slice(&[seed; 32]);
        prop_assume!(key.is_ok());
        let signature: Option<Signature> = key.ok().and_then(|k| k.sign_prehash(&digest).ok());
        let raw = signature.map(|s| s.to_bytes().to_vec()).unwrap_or_default();
        let parsed = EcdsaSignature::from_raw(&raw).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(EcdsaSignature::from_der(&parsed.to_der()), Ok(parsed));
        prop_assert_eq!(parsed.to_raw().to_vec(), raw);
    }
}
