# What Tela has seen FDMS do

This is Tela's own record of how ZIMRA's test system behaves, and what is still unproven. Everything here comes from Tela's own runs. What ZIMRA's documents say, and what other clients report, is in [DESIGN.md](../DESIGN.md#13-open-questions). "§" means a section of ZIMRA's Fiscal Device Gateway API v7.2.

**Seen is not the same as required.** FDMS has not refused anything in these runs, and nothing wrong was sent on purpose. So they show what it accepts, not what it would refuse. The live system has never been tried.

What is said about signing texts relies on FDMS checking the signatures, as §8.2.1 says (RCPT020). Tela hasn't tested that with a wrong one.

## The runs

All on ZIMRA's test system. Days 1 to 5 were on Linux: days 1 to 3 on 30 December 2026, and days 4 and 5 on 31 December. Days 6 to 8 were on an Android phone, on 1 January 2027. Days 1 to 4 ran `tela test-day`. Day 5 ran `packaging/api_test_day.py`, which uses the local API. Days 6 to 8 ran the app in `crates/ffi/android/day`. The device was in online mode and signed with a P-256 key. Other software had used it before.

| Run | Currencies | Taxes | Paid by | Receipts |
|---|---|---|---|---|
| Day 1 | USD | Exempt and 0% | Cash and card, but the card total came to zero | 2 |
| Day 2 | USD and ZWG | Exempt and 0% | The same | 4 |
| Day 3 | USD and ZWG | Exempt and 15.5% | Cash and card, both with a total left | 6 |
| Day 4 | USD and ZWG | Exempt and 15.5% | The same as day 3 | 6 |
| Day 5 | USD | 15.5% | Cash | 4 |
| Day 6 | USD | 15.5% | Cash | 4 |
| Day 7 | USD | 15.5% | Cash | 4 |
| Day 8 | USD | 15.5% | Cash | 12 |

FDMS accepted all 42 receipts without validation errors, and closed each day without anyone using ZIMRA's portal.

Day 4 repeated day 3 with `v0.1.1`, built from its source, in the folder that the earlier version had used. So it shows that the update carries on correctly. It shows nothing new about FDMS.

Day 5 ran the published `v0.1.1` download for Linux. Every step went through `tela serve`, and each receipt was asked for twice with the same key, which gave the same receipt. So a till can do a whole day through the API. FDMS can't tell the API from the command line, so what it adds about FDMS is only R15.

Day 6 issued the same receipts as day 5, from a Pixel 6a with Android 17, through the Kotlin library. The phone was registered in place of the computer, after its activation was reset in ZIMRA's portal, and with a new key in its secure hardware. That key signed the receipts, the close and the TLS connections. The second receipt was signed with the phone in airplane mode, and waited until the connection was back. What it adds about FDMS is R16.

Day 7 issued the same receipts from the same phone, all online, seconds after its certificate was renewed with the same key. Every call of that day used the new certificate. What it adds about FDMS is C6.

Day 8 was a long outage on the same phone. It opened the day and sold once with a connection. Then, in airplane mode, it signed nine sales and a return of the first of them. They stayed on the phone for five hours, until the app was used again. FDMS then accepted all ten in order and one more sale, and closed the day. The app held them back for most of that time, while the phone itself may have been online. FDMS can't tell the difference, because it heard nothing from the device. What it adds about FDMS is the rest of R16.

## Proven

"Kept by" names the test that fails if Tela stops doing it this way. These tests use made-up data or a fake FDMS. They keep Tela the same, and are not evidence about ZIMRA.

### Connecting

| ID | FDMS | Seen on | It doesn't show | Kept by |
|---|---|---|---|---|
| C1 | names the taxpayer and registers a device before that device has a certificate | Registration | | `a_new_device_registers_and_does_a_whole_day` |
| C2 | issues a certificate for a P-256 key, valid for about six months | Registration, and the renewal before day 7 | RSA keys | The same |
| C3 | registers a device again that other software had registered, and reports that software's last closed day | Registration, and again for the phone on day 6, which took over from Tela on a computer. For the phone, its activation was reset in ZIMRA's portal first | What FDMS answers without the reset. Whether there was one the first time isn't recorded | `a_device_from_other_software_carries_on_from_its_last_day` |
| C4 | accepts Tela's TLS connection with the device's certificate, and has a certificate of its own from an authority on Mozilla's list | All days | Which TLS version and cipher were used | `a_new_device_registers_and_does_a_whole_day` |
| C5 | takes the paths and the `DeviceModelName` and `DeviceModelVersion` headers in section 7.1 of the design | All days | Whether it checks the headers | `each_request_has_the_headers_and_the_exact_body` |
| C6 | renews a certificate while no day is open, and takes the new one at once for a whole day. The new one is valid for about six months from the renewal, so the time left on the old one is not added | Before day 7, hours after the device was registered | Whether the old certificate still works (U8). Renewing one that is about to end, or has ended | `a_certificate_is_renewed_while_the_service_runs` |

### Receipts

| ID | FDMS accepts | Seen on | It doesn't show | Kept by |
|---|---|---|---|---|
| R1 | the signing text in section 5.1 of the design, hashed once | All days | | `receipts_match_their_published_hashes` |
| R2 | ECDSA signatures sent as DER | All days | Whether raw signatures are refused | `an_ecdsa_signature_covers_the_signing_string_hashed_once` |
| R3 | no previous hash in the first receipt of a day, even when the device has issued receipts before | All days | | `first_receipt_of_a_day_signs_no_previous_hash` |
| R4 | the previous receipt's hash in every later receipt of the day | All days | | The same |
| R5 | an empty percentage for exempt, `0.00` for 0% and `15.50` for 15.5% in the signing text | Exempt on days 1 to 4, 0% on days 1 and 2, 15.5% on days 3 to 8 | | `exempt_and_zero_rated_sign_differently`, `percentages_always_have_two_decimals` |
| R6 | receipt numbers that carry on from other software, and from one day to the next, while the day's own counter restarts at 1 | All days | | `a_device_from_other_software_carries_on_from_its_last_day`, `receipts_are_numbered_chained_and_queued` |
| R7 | a credit note for part of an invoice, with negative prices, totals and payments | All days | A note for an invoice from an earlier day | `the_saved_requests_have_the_fields_fdms_lists` |
| R8 | a credit note that names its invoice by device, day and receipt number, without FDMS's own receipt ID | All days | The same | The same |
| R9 | prices with tax and prices without | With on all days, without on days 3 and 4 | | `tax_is_added_when_prices_exclude_it` |
| R10 | tax worked out once on the sum of the lines: 3.33 and 4.44 at 15.5% gave 1.04, where rounding each line gives 1.05 | Days 3 and 4 | Whether 1.05 is refused | `tax_is_rounded_once_for_each_tax_not_on_each_line` |
| R11 | half a cent of tax rounded up: 3.00 without tax at 15.5% is 46.5 cents, sent as 0.47 | Days 3 and 4 | Whether 0.46 is refused | `a_whole_test_day_runs_and_can_run_again` |
| R12 | receipts without a buyer or a tax code | All days | Receipts with them | `receipts_are_numbered_chained_and_queued` |
| R13 | the QR link, made from the raw signature bytes. ZIMRA's site shows all 24 receipts of days 1 to 3 and 5 to 7 as valid. With one digit of the code changed, it says that the invoice isn't received yet | The links of days 1 to 3 and 5, opened on 31 December 2026, and of days 6 and 7, opened on 1 January 2027. The last receipt of day 8 too, the only one of that day that was opened | | `qr_data_matches_a_published_receipt` |
| R14 | the link between a credit note and its invoice. ZIMRA's site lists the right credited amount on all eight invoices that have a note | The same | | `the_saved_requests_have_the_fields_fdms_lists` |
| R15 | a line total rounded to the cent from price × quantity: 1.99 × 0.333 is 0.66267, sent as 0.66, and 3.49 × 1.275 is 4.44975, sent as 4.45. A return of the first was accepted too, as -0.66 | Days 5 to 7. The first and its return again on day 8 | Exactly half a cent (U18). Whether a total one cent out is refused (U12) | `the_api_test_day_runs_and_carries_on_after_stopping` |
| R16 | receipts signed without a connection and sent in order once it was back, followed by later ones | Day 6, for one receipt and a few seconds. Day 8, for ten receipts and five hours | An outage longer than five hours, or one that runs past midnight or up to the longest day. An open-day message that was late too | The emulator's test day in `crates/ffi/android/test.sh`, `a_whole_day_without_a_connection_is_sent_afterwards` |

### Days

| ID | FDMS | Seen on | It doesn't show | Kept by |
|---|---|---|---|---|
| D1 | closes a day signed with the text in section 5.2 of the design | All days | A day that closes on a later date than it opened | `a_day_signs_its_counters_in_the_written_order` |
| D2 | takes the totals sorted by type, then currency, then tax ID or money type. ZIMRA's sample has currency last | Days 3 and 4. Days 1 and 2 had too little in them to tell | Whether taxes are sorted by ID or by rate. Both gave the same order | The same |
| D3 | takes cash before card, which is the order of ZIMRA's numbers and not of the alphabet | Days 3 and 4 | Other ways of paying | The same |
| D4 | takes money types without the stray `L` in ZIMRA's sample | All days | | The same |
| D5 | takes totals with the zero ones left out | Days 1 to 4, such as the tax on exempt sales | Whether zeros are refused | The same |
| D6 | allows several fiscal days on one date | Days 1 to 3, days 4 and 5, and days 6 to 8 | | `a_whole_test_day_runs_and_can_run_again` |

## Not proven yet

"Question" is the number in section 13 of the design. U1 is now R13, U2 is R15, U9 is R16, and part of U8 is C6. **A receipt that FDMS marks Red can't be withdrawn, and its day has to be closed by hand in ZIMRA's portal.** Try one new thing per day, on a test device only, so that a refusal has one possible cause.

### Can be tried with Tela as it is

| ID | Unknown | Question | How to settle it |
|---|---|---|---|
| U3 | Is half a cent rounded away from zero on a credit note too? | 9 | Credit the 3.00 without tax of R11. Its tax is -46.5 cents, and Tela sends -0.47 |
| U4 | Can a credit note change an invoice from an earlier day? | | Issue one the day after |
| U5 | Are debit notes, discount lines, tax codes, buyers and other ways of paying accepted as Tela sends them? | | One of each, on separate days |
| U6 | Does a day sign the date it opened, and not the date it closed? | | Open before midnight and close after |
| U7 | Which counter closes a day without receipts? | 14 | Open a day and close it |
| U10 | Does all this hold on Windows? The local API was tried on day 5 | | A normal day there. Then one with the key in the computer's TPM (`--key-store tpm`) |
| U18 | Is a price × quantity of exactly half a cent rounded away from zero? | 9 | A sale of 0.5 kg at 0.25. Tela makes it 0.13. Rounding to the even cent makes it 0.12 |

### Needs a test tool, or something wrong sent on purpose

| ID | Unknown | Question | What it needs |
|---|---|---|---|
| U8 | Does the old certificate still work after a renewal, or until the new one is used? | 16 | A call with the old certificate after renewing, which Tela never makes, or a renewal whose answer gets lost |
| U11 | Does sending a receipt again return the first answer, and does that repeat its validation errors? | 13 | Sending the saved request twice, for a clean receipt and for one with errors |
| U12 | How big a difference in tax or totals is allowed? | 9 | Receipts one cent out, then two |
| U13 | Are raw ECDSA signatures refused? | 1 | One receipt with a raw signature |
| U14 | How far ahead can a receipt be dated? | 19 | Receipts with later and later dates |
| U15 | Must a buyer's TIN have ten digits? | 12 | A receipt with a shorter TIN, which `core` refuses now |
| U16 | Can a note use a tax rate that has ended? | 11 | A rate that ended after the invoice, so perhaps an answer from ZIMRA instead |
| U17 | Are taxes sorted by ID or by rate? | | A device whose tax with the higher ID has the lower rate |

## Adding to this

- **Only FDMS's own answer counts.** A passing test or an answer from the fake FDMS doesn't.
- Say when it was, what was sent and what came back. Say what it doesn't show, and whether another way of doing it would have given the same bytes.
- Move an item out of "Not proven yet" only when its own question is answered. If FDMS refuses something, record that too, with the code.
- If something here turns out to be wrong, correct it and say what changed. Don't delete it quietly.
- If it answers an open question, update section 13 of the design as well.
- **Leave out** device numbers, serials, taxpayer and buyer details, receipt links, verification codes, hashes and signatures. A signing text has the device number in it.
