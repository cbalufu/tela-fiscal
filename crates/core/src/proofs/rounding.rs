//! Proofs that rounding is right. `cargo kani` runs them; nothing else builds
//! them. DESIGN.md section 11 says what they cover and what they trust.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::*;

/// The answer to the last division, for [`assert_nearest`].
static ANSWER: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn answer() -> u128 {
    let [high, low] = &ANSWER;
    u128::from(high.load(Relaxed)) << 64 | u128::from(low.load(Relaxed))
}

/// Division by its definition: the one whole number whose multiple fits below
/// `amount` with less than `by` left over. It takes the place of the
/// processor's division, which the solver can't handle at this size.
fn exact_division(amount: i128, by: i128) -> Option<i128> {
    assert!(amount >= 0 && by > 0);
    let (amount, by) = (amount.unsigned_abs(), by.unsigned_abs());
    // Every answer is below 2^93, and so its multiple below 2^128.
    assert!(by < 1 << 35 && amount >> 93 < by);
    let [high, low] = &ANSWER;
    high.store(u64::from(kani::any::<u32>() >> 3), Relaxed);
    low.store(kani::any(), Relaxed);
    let multiple = answer().wrapping_mul(by);
    kani::assume(multiple <= amount && amount - multiple < by);
    i128::try_from(answer()).ok()
}

/// Proves that `rounded` is the whole number nearest to `amount / by`, with
/// halves rounded up. `amount` must not be negative.
fn assert_nearest(rounded: Cents, amount: i128, by: i128) {
    assert!(i128::from(rounded.get()) == answer() as i128);
    // Multiplying the answer itself, now that it is known to be `rounded`, lets
    // the solver see that it has met this multiple before.
    let twice = answer().wrapping_mul((by * 2).unsigned_abs()) as i128;
    assert!(twice - amount * 2 <= by);
    assert!(amount * 2 - twice < by);
}

/// Any amount that isn't negative.
fn any_sale() -> Cents {
    Cents::new(i64::from(kani::any::<u32>()) << 31 | i64::from(kani::any::<u32>() >> 1))
}

fn any_percent() -> TaxPercent {
    let hundredths = kani::any();
    kani::assume(hundredths <= TaxPercent::MAX_HUNDREDTHS);
    TaxPercent::from_hundredths(hundredths).unwrap()
}

/// Every price and quantity that Tela can hold.
#[kani::proof]
#[kani::stub(i128::checked_div, exact_division)]
fn a_line_total_is_the_nearest_cent() {
    let (price, quantity) = (Price(any_sale().get()), Quantity(kani::any()));
    let product = i128::from(price.0) * i128::from(quantity.0);
    if let Some(total) = price.times(quantity) {
        assert_nearest(total, product, PRODUCT_PER_CENT);
    }
}

/// Every price and quantity that Tela can hold.
#[kani::proof]
#[kani::stub(i128::checked_div, exact_division)]
fn a_line_total_is_refused_only_when_too_large() {
    let (price, quantity) = (Price(any_sale().get()), Quantity(kani::any()));
    let product = i128::from(price.0) * i128::from(quantity.0);
    if price.times(quantity).is_none() {
        assert!(product > i128::from(i64::MAX) * PRODUCT_PER_CENT);
    }
}

/// Every amount and every rate.
#[kani::proof]
#[kani::stub(i128::checked_div, exact_division)]
fn tax_added_on_top_is_the_nearest_cent() {
    let (amount, percent) = (any_sale(), any_percent());
    let product = i128::from(amount.get()) * i128::from(percent.hundredths());
    match tax_on(amount, percent) {
        Some(tax) => assert_nearest(tax, product, 10_000),
        None => assert!(product > i128::from(i64::MAX) * 10_000),
    }
}

/// Every amount and every rate. The tax is never refused, and never more than
/// the price it is in.
#[kani::proof]
#[kani::stub(i128::checked_div, exact_division)]
fn tax_inside_a_price_fits_in_it() {
    let (amount, percent) = (any_sale(), any_percent());
    assert!(tax_within(amount, percent).is_some_and(|tax| tax <= amount));
}

/// Every amount and every rate.
#[kani::proof]
#[kani::stub(i128::checked_div, exact_division)]
fn tax_inside_a_price_is_the_nearest_cent() {
    let (amount, percent) = (any_sale(), any_percent());
    let rate = i128::from(percent.hundredths());
    // The proof above shows that there always is one.
    if let Some(tax) = tax_within(amount, percent) {
        assert_nearest(tax, i128::from(amount.get()) * rate, rate + 10_000);
    }
}

static ASKED: [AtomicU64; 2] = [const { AtomicU64::new(u64::MAX) }; 2];

/// Any division at all, as long as the same question gets the same answer. The
/// proof below asks only one.
fn same_division(amount: i128, _by: i128) -> Option<i128> {
    for (asked, part) in ASKED.iter().zip([amount, amount >> 64]) {
        let part = (part & i128::from(u64::MAX)) as u64;
        let before = asked.swap(part, Relaxed);
        assert!(before == u64::MAX || before == part);
    }
    i128::try_from(answer()).ok()
}

/// A credit note takes back exactly what the sale added. This also carries the
/// proofs above over to negative amounts, except the lowest one an `i64` holds,
/// which has no opposite.
#[kani::proof]
#[kani::unwind(3)]
#[kani::stub(i128::checked_div, same_division)]
fn a_refund_rounds_like_the_sale() {
    ANSWER[1].store(kani::any(), Relaxed);
    let (amount, by) = (kani::any(), kani::any());
    kani::assume(amount >= 0 && by > 0);
    if let Some(rounded) = divide(amount, by) {
        assert!(divide(-amount, by) == Some(Cents::new(-rounded.get())));
    }
}
