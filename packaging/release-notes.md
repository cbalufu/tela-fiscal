> **For ZIMRA's test system only.** This version can't reach ZIMRA's live system, and its receipts have no legal value. Tela is not affiliated with or endorsed by ZIMRA, and using it is not ZIMRA approval.

The first release of Tela, open-source fiscalisation middleware for Zimbabwe's FDMS. Your software sends a sale, and gets back a signed and numbered receipt with its QR code and verification code. Tela sends it to ZIMRA by itself.

**Start with the [getting-started guide](https://github.com/cbalufu/tela-fiscal/blob/main/docs/getting-started.md).** It is also in each download.

| Computer | File |
|---|---|
| Windows, 64-bit Intel or AMD | the one ending in `windows-x86_64.zip` |
| Linux, 64-bit Intel or AMD | the one ending in `linux-x86_64.tar.gz` |

`SHA256SUMS` lets you check a download. The Windows program isn't signed, so Windows may warn about it.

## Tested against ZIMRA

FILL IN after the test day: the date, what ZIMRA accepted, and which open questions in DESIGN.md it settled.

## Not there yet

- ZIMRA's live system
- signing keys held in hardware
- selling through a long outage with ZIMRA's offline mode
- databases other than SQLite
- libraries for Android and iPhone

If one device's records can't be opened, `tela serve` doesn't start for any of them. Addresses, fields and commands can still change before `v1.0`.
