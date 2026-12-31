//! Proofs that a day's totals are right. `cargo kani` runs them; nothing else
//! builds them. DESIGN.md section 11 says what they cover and what they trust.

use super::*;
use crate::receipt::ReceiptTax;

/// Takes the place of the standard library's map, which is too big for the
/// solver. It watches one key and forgets the rest, which hold anything.
///
/// The key and its value can be anything, so what is proved for it holds for
/// every total, after any number of earlier receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BTreeMap<K, V> {
    watched: K,
    value: V,
    other: V,
}

impl Default for BTreeMap<CounterKey, Cents> {
    fn default() -> Self {
        Self {
            watched: any_key(),
            value: any_cents(),
            other: any_cents(),
        }
    }
}

impl BTreeMap<CounterKey, Cents> {
    pub(super) const fn entry(&mut self, key: CounterKey) -> Entry<'_> {
        Entry { map: self, key }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&CounterKey, &Cents)> {
        core::iter::once((&self.watched, &self.value))
    }
}

pub(super) struct Entry<'a> {
    map: &'a mut BTreeMap<CounterKey, Cents>,
    key: CounterKey,
}

impl<'a> Entry<'a> {
    pub(super) fn or_default(self) -> &'a mut Cents {
        if self.key == self.map.watched {
            &mut self.map.value
        } else {
            self.map.other = any_cents();
            &mut self.map.other
        }
    }
}

fn any_cents() -> Cents {
    Cents::new(kani::any())
}

fn any_tax_id() -> TaxId {
    let id = TaxId::new(kani::any());
    kani::assume(id.is_ok());
    id.unwrap()
}

fn any_percent() -> Option<TaxPercent> {
    // Too high a rate becomes `None`, which is an exempt tax.
    TaxPercent::from_hundredths(kani::any()).ok()
}

fn any_of<T: Copy, const N: usize>(values: [T; N]) -> T {
    let index: usize = kani::any();
    kani::assume(index < N);
    values[index]
}

fn any_money_type() -> MoneyType {
    use MoneyType::*;
    any_of([
        Cash,
        Card,
        MobileWallet,
        Coupon,
        Credit,
        BankTransfer,
        Other,
    ])
}

fn any_receipt_type() -> ReceiptType {
    use ReceiptType::*;
    any_of([FiscalInvoice, CreditNote, DebitNote])
}

fn any_key() -> CounterKey {
    use TaxCounter::*;
    if kani::any() {
        return CounterKey::Balance {
            currency: kani::any(),
            money_type: any_money_type(),
        };
    }
    CounterKey::ByTax {
        counter: any_of([
            SaleByTax,
            SaleTaxByTax,
            CreditNoteByTax,
            CreditNoteTaxByTax,
            DebitNoteByTax,
            DebitNoteTaxByTax,
        ]),
        currency: kani::any(),
        tax_id: any_tax_id(),
        tax_percent: any_percent(),
    }
}

fn any_tax_line() -> ReceiptTax {
    ReceiptTax {
        tax_id: any_tax_id(),
        tax_code: None,
        tax_percent: any_percent(),
        tax_amount: any_cents(),
        sales_amount_with_tax: any_cents(),
    }
}

fn any_payment() -> Payment {
    Payment {
        money_type: any_money_type(),
        amount: any_cents(),
    }
}

/// How much a receipt should move one total, worked out from §6 without using
/// the code being proved.
fn expected_move(
    total: CounterKey,
    receipt_type: ReceiptType,
    receipt_currency: Currency,
    taxes: &[ReceiptTax; 2],
    payments: &[Payment; 2],
) -> i128 {
    use ReceiptType::*;
    use TaxCounter::*;
    let mut sum = 0;
    match total {
        CounterKey::ByTax {
            counter,
            currency,
            tax_id,
            tax_percent,
        } => {
            for line in taxes {
                let amount = match (counter, receipt_type) {
                    (SaleByTax, FiscalInvoice)
                    | (CreditNoteByTax, CreditNote)
                    | (DebitNoteByTax, DebitNote) => line.sales_amount_with_tax,
                    (SaleTaxByTax, FiscalInvoice)
                    | (CreditNoteTaxByTax, CreditNote)
                    | (DebitNoteTaxByTax, DebitNote) => line.tax_amount,
                    _ => continue,
                };
                if currency == receipt_currency
                    && line.tax_id == tax_id
                    && line.tax_percent == tax_percent
                {
                    sum += i128::from(amount.get());
                }
            }
        }
        CounterKey::Balance {
            currency,
            money_type,
        } => {
            for payment in payments {
                if currency == receipt_currency && payment.money_type == money_type {
                    sum += i128::from(payment.amount.get());
                }
            }
        }
    }
    sum
}

/// Whatever the day held before, each total moves by exactly its own lines, and
/// a refused receipt moves nothing.
#[kani::proof]
#[kani::unwind(4)]
fn each_total_moves_by_exactly_its_own_lines() {
    let mut day = DayCounters::new();
    let before = day.0.value;
    let (receipt_type, currency) = (any_receipt_type(), kani::any());
    let taxes = [any_tax_line(), any_tax_line()];
    let payments = [any_payment(), any_payment()];

    let lines = ReceiptTaxes::in_any_order(taxes.to_vec());
    let result = day.add_receipt(receipt_type, currency, &lines, &payments);

    let moved = i128::from(day.0.value.get()) - i128::from(before.get());
    if result.is_ok() {
        let expected = expected_move(day.0.watched, receipt_type, currency, &taxes, &payments);
        assert!(moved == expected);
    } else {
        assert!(moved == 0);
    }
    kani::cover!(result.is_ok() && moved != 0);
    kani::cover!(result == Err(CounterError::Overflow));
}

/// A counted receipt adds the same to the money totals as to the sales totals,
/// so the two always agree. Its payments all go the right way.
#[kani::proof]
#[kani::unwind(4)]
fn money_and_sales_totals_move_together() {
    let receipt_type = any_receipt_type();
    let [a, b] = [any_tax_line(), any_tax_line()];
    let sales =
        i128::from(a.sales_amount_with_tax.get()) + i128::from(b.sales_amount_with_tax.get());
    let payments = [any_payment(), any_payment()];

    let lines = ReceiptTaxes::in_any_order(vec![a, b]);
    let result = DayCounters::new().add_receipt(receipt_type, kani::any(), &lines, &payments);

    if result.is_ok() {
        let mut paid = 0;
        for payment in payments {
            let amount = i128::from(payment.amount.get());
            assert!(match receipt_type {
                ReceiptType::CreditNote => amount <= 0,
                ReceiptType::FiscalInvoice | ReceiptType::DebitNote => amount >= 0,
            });
            paid += amount;
        }
        assert!(paid == sales);
    }
    kani::cover!(result.is_ok() && sales != 0);
}
