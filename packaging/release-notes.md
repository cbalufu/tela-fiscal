> **For ZIMRA's test system only.** This version can't reach ZIMRA's live system, and its receipts have no legal value. Tela is not affiliated with or endorsed by ZIMRA, and using it is not ZIMRA approval.

Seven fixes to Tela, open-source fiscalisation middleware for Zimbabwe's FDMS. Your software sends a sale, and gets back a signed and numbered receipt with its QR code and verification code. Tela sends it to ZIMRA by itself.

**If you use `v0.1.0`, please update**, above all on a Linux computer that other people use too.

**Start with the [getting-started guide](https://github.com/cbalufu/tela-fiscal/blob/main/docs/getting-started.md).** It is also in each download.

| Computer | File |
|---|---|
| Windows, 64-bit Intel or AMD | the one ending in `windows-x86_64.zip` |
| Linux, 64-bit Intel or AMD | the one ending in `linux-x86_64.tar.gz` |

`SHA256SUMS` lets you check a download. The Windows program isn't signed, so Windows may warn about it.

## Fixed since v0.1.0

- **Other users of a Linux or macOS computer could sometimes read `tela.db` and its backups**, which name buyers. That depended on the permissions of the folder. New files can only be read by their owner. For the files you already have, see below.
- One device that couldn't be opened stopped `tela serve` for all of them. Now the others keep working, and calls about that one say what is wrong.
- A device whose key file or passphrase was lost couldn't be registered again in the same folder. Now it can, with a new key, and it carries on from its receipts.
- Registering again with a new model version used it once and then forgot it.
- A passphrase or receipt file saved by Windows PowerShell could be refused, because of an invisible mark at its start.
- After an outage, the status showed the old problem until every waiting receipt was sent.
- `tela submit` could wait 60 seconds for ZIMRA before it signed. Now it waits 5 at most.

None of these changes how receipts are numbered or signed.

## Updating from v0.1.0

1. Stop Tela, and wait until it has ended.
2. Unpack the new download, and put its files over the old ones. Leave `tela-data` where it is. You don't register again.
3. On Linux, run this once beside `tela-data`, so that only you can read the files that are already there:

   ```
   chmod -R go= tela-data
   ```

4. Start Tela.

On Windows, the files have the permissions of their folder, so keep `tela-data` in a folder that only you can open.

## Tested against ZIMRA

On 31 December 2026, `v0.1.1` ran a whole fiscal day on ZIMRA's test system. ZIMRA accepted all six receipts without errors, and closed the day automatically. The day had USD and ZWG, 15.5% and exempt tax, and cash and card. It carried on in the `tela-data` folder of the earlier version, without registering again.

That was with the command line on Linux, built from the same source as these downloads. **The downloads themselves haven't been used with ZIMRA**, and that day didn't need any of the seven fixes, which were tested against a fake FDMS.

On 30 December 2026, the code that became `v0.1.0` registered a device on ZIMRA's test system and ran three whole fiscal days there. That was with the command line on Linux, built from the source. ZIMRA accepted all twelve receipts without errors, and closed each day automatically. Its website shows all twelve as valid when their QR links are opened.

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

Addresses, fields and commands can still change before `v1.0`.
