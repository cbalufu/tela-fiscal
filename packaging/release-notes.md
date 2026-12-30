> **For ZIMRA's test system only.** This version can't reach ZIMRA's live system, and its receipts have no legal value. Tela is not affiliated with or endorsed by ZIMRA, and using it is not ZIMRA approval.

The first release of Tela, open-source fiscalisation middleware for Zimbabwe's FDMS. Your software sends a sale, and gets back a signed and numbered receipt with its QR code and verification code. Tela sends it to ZIMRA by itself.

**Start with the [getting-started guide](https://github.com/cbalufu/tela-fiscal/blob/main/docs/getting-started.md).** It is also in each download.

| Computer | File |
|---|---|
| Windows, 64-bit Intel or AMD | the one ending in `windows-x86_64.zip` |
| Linux, 64-bit Intel or AMD | the one ending in `linux-x86_64.tar.gz` |

`SHA256SUMS` lets you check a download. The Windows program isn't signed, so Windows may warn about it.

## Tested against ZIMRA

On 30 December 2026, Tela's command line registered a device on ZIMRA's test system and ran three whole fiscal days there. That was on Linux, built from the source and not from these downloads, which have the same code for signing and sending. ZIMRA accepted all twelve receipts without errors, and closed each day automatically.

| Day | Currencies | Taxes |
|---|---|---|
| 1 | USD | Exempt and 0% |
| 2 | USD and ZWG | Exempt and 0% |
| 3 | USD and ZWG | 15.5% and exempt, paid by cash and card |

That covers invoices, credit notes, prices with and without tax, signatures, and the totals that close a day. On day 3, ZIMRA accepted tax worked out on the sum of the lines, and half a cent rounded up.

## Not proven with ZIMRA yet

- **How big a rounding difference ZIMRA allows.** It accepted Tela's rounding, which doesn't show that it would refuse another.
- **Half a cent of tax on a credit note.**
- **A price times a quantity that needs rounding**, as with goods sold by weight.
- **The local API, sending again after a failure, and renewing a certificate.** These have only been tested against a fake FDMS.
- **The Windows program.** Its tests pass, but it hasn't been used with ZIMRA's system.

[Section 13 of the design](https://github.com/cbalufu/tela-fiscal/blob/main/DESIGN.md#13-open-questions) has the full list. If you find an answer, please [open an issue](https://github.com/cbalufu/tela-fiscal/issues), without taxpayer details or keys.

## Not built yet

- ZIMRA's live system
- signing keys held in hardware
- ZIMRA's offline mode. Tela does keep selling through an outage, and sends the receipts afterwards
- databases other than SQLite
- libraries for Android and iPhone

If one device's records can't be opened, `tela serve` doesn't start for any of them. Addresses, fields and commands can still change before `v1.0`.
