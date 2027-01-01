# Getting started with Tela

> **For ZIMRA's test system only.** Receipts from this version have no legal value, and it can't reach ZIMRA's live system. Don't give them to customers. Tela is not affiliated with or endorsed by ZIMRA, and using it is not ZIMRA approval.

Tela runs beside your till or accounting software. You send it a sale, and it gives back what a fiscal receipt needs: the numbers, the QR code text and the verification code. It sends the receipt to ZIMRA by itself.

This guide goes from the download to your first test receipt.

## 1. What you need

- A 64-bit Windows or Linux computer with an Intel or AMD processor. Its clock must be right.
- A device on ZIMRA's **test** system. Only ZIMRA can give you one. You need its:
  - device number
  - serial number
  - model name and version, exactly as registered
  - activation key, which has 8 characters and works once

Never use the details of a live device.

## 2. Download

Get the file for your computer from the [releases page](https://github.com/cbalufu/tela-fiscal/releases):

- Windows: the one ending in `windows-x86_64.zip`
- Linux: the one ending in `linux-x86_64.tar.gz`

If there is no release yet, build Tela from its source. The [README](https://github.com/cbalufu/tela-fiscal#build-and-test) says what that needs.

**Check the file.** The same page has `SHA256SUMS`. Its line for your file must match what this prints:

```
Get-FileHash tela-*.zip                  # Windows, in PowerShell
sha256sum tela-*.tar.gz                  # Linux
```

**Unpack it** into a folder that only you can open, such as one in your user folder. Tela will keep the device's signing key there. Nothing has to be installed.

Then open a terminal in that folder. On Windows, that is PowerShell. This should print the list of commands:

```
.\tela help                              # Windows
./tela help                              # Linux
```

Windows may warn that it doesn't know the program, because it isn't signed by a company Windows knows. Only go on if the check above matched.

From here on, the commands are the same on both, so this guide writes `./tela`. PowerShell takes that too.

**To update an earlier version,** stop Tela and wait until it has ended. Unpack the new download, and put its files over the old ones. Leave `tela-data` where it is: the new version carries on from it, and you don't register again. Then start Tela.

## 3. Register the device

Use your own details in place of these:

```
./tela register --device 321 --serial SN-1 --model-name Server --model-version v1
```

If other software used this device before, add `--last-receipt` with the last global number it issued.

Tela asks for the activation key. It doesn't show as you type. **Never put the key in the command itself.** Tela then shows who the device belongs to. Type `yes` only if that is right, because it uses up the key.

Last, you choose a passphrase that protects the signing key. Keep it safe: without it, the device has to be registered again. To do that, choose Reset Device Activation in ZIMRA's portal, move `device-<number>.key` out of `tela-data`, and run `register` again. Keep the rest of `tela-data`, because it has the receipts.

### On Windows: keep the key in the security chip

This is newer than `v0.1.1`, and hasn't been tried with ZIMRA yet.

Most computers with Windows 11 have a security chip, called a TPM. It can hold the signing key, so that nobody can copy it and you need no passphrase. Add this when you register:

```
./tela register --device 321 --serial SN-1 --model-name Server --model-version v1 --key-store tpm
```

- **Always run Tela as the same Windows user.** Others can't use the key.
- **The key can't be moved or backed up.** If the chip is cleared, Windows is installed again or the computer breaks, register again as described above. Send every receipt and close the day first if you still can.
- To register devices through the service instead, start it with `./tela serve --key-store tpm`.

`./tela status` says where the key is, under `Signing key`.

## 4. Run a whole test day

```
./tela test-day --device 321
```

This opens a fiscal day, issues two invoices and a credit note, and closes the day. It ends with `The whole test day worked`. If it stops halfway, run it again: it carries on with the same day.

## 5. Connect your software

Start the service, and leave it running:

```
./tela serve
```

It asks for the passphrase if a key needs one, then listens on `http://127.0.0.1:8437`. Only programs on the same computer can reach it. Each call needs the token that Tela saved in `tela-data/api-token`. Treat the token like a password.

Open a second terminal in the same folder for the calls below. Use your own device number in place of 321.

**On Linux:**

```
api=http://127.0.0.1:8437/v1/devices/321
auth="Authorization: Bearer $(cat tela-data/api-token)"

# Open the day, then see the seller's details and the tax rates.
curl -X POST "$api/days" -H "$auth"
curl "$api/config" -H "$auth"

# Issue the receipt in receipt.json (below).
curl "$api/receipts" -H "$auth" -H "Idempotency-Key: sale-1001" --data-binary @receipt.json

# See where the device stands, then close the day.
curl "$api/status" -H "$auth"
curl -X POST "$api/days/current/close" -H "$auth"
```

**On Windows, in PowerShell:**

```
$api = "http://127.0.0.1:8437/v1/devices/321"
$auth = @{ Authorization = "Bearer $(Get-Content tela-data\api-token)" }

# Open the day, then see the seller's details and the tax rates.
Invoke-RestMethod "$api/days" -Method Post -Headers $auth | ConvertTo-Json -Depth 5
Invoke-RestMethod "$api/config" -Headers $auth | ConvertTo-Json -Depth 5

# Issue the receipt in receipt.json (below).
$sale = $auth + @{ "Idempotency-Key" = "sale-1001" }
Invoke-RestMethod "$api/receipts" -Method Post -Headers $sale -InFile receipt.json -ContentType "application/json" | ConvertTo-Json -Depth 5

# See where the device stands, then close the day.
Invoke-RestMethod "$api/status" -Headers $auth | ConvertTo-Json -Depth 5
Invoke-RestMethod "$api/days/current/close" -Method Post -Headers $auth | ConvertTo-Json -Depth 5
```

**The receipt.** Save this as `receipt.json`:

```json
{
  "type": "FiscalInvoice",
  "invoiceNo": "INV-1001",
  "currency": "USD",
  "taxInclusive": true,
  "lines": [
    {"name": "Bread", "hsCode": "19059090", "price": "1.10", "quantity": "2", "taxId": 3}
  ],
  "payments": [{"type": "Cash", "amount": "2.20"}]
}
```

- **`taxId`** has to be one of the `taxes` that `config` lists. Choose one whose dates include today. A tax without a `taxPercent` is exempt. If the seller has no `vatNumber`, they can't charge a tax above 0%.
- **Amounts are text**, such as `"2.20"`, not numbers.
- **`invoiceNo`** must never repeat for the taxpayer.

Tela checks the receipt before it signs it, and says why if something is wrong. It never changes a receipt to make it fit.

**Closing** can take a moment. If the answer has `not_all_sent` or `close_initiated`, repeat the call after a few seconds, until it says `closed`.

## 6. Print the receipt

| Print | From |
|---|---|
| Seller's name, TIN, VAT number and address | `seller` in the answer to `config` |
| Device number and serial number | `deviceId` and `deviceSerialNo` in the same answer |
| Receipt number and day | `receiptGlobalNo`, `receiptCounter` and `fiscalDayNo` in the answer to the receipt |
| Date | `receiptDate` in the same answer, not your own clock |
| Total and tax | `total` and `taxes` |
| QR code | `qrUrl`, as the text of the code |
| Verification code | `verificationCode`, under the QR code |

This is what Tela gives you, not ZIMRA's full list of what a receipt must show. You can print as soon as you have the answer, even if ZIMRA doesn't have the receipt yet.

## 7. Five rules that prevent trouble

1. **Save the `Idempotency-Key` before you call, and use the same one to try again.** The same key and sale give the same receipt, never a second one. A new key makes a new receipt.
2. **Close the day in time.** Tela doesn't close it for you. `closeSoon` in the status says when to warn the user.
3. **Use a device in one place only.** Never run a copy of the `tela-data` folder on another computer.
4. **Don't put back an old copy of `tela-data`.** The receipts made since then are missing from it. If ZIMRA has them, Tela stops signing.
5. **Never delete `tela-data`.** It has the signing key and every receipt.

Only one Tela can use the folder at a time. Stop `tela serve` with Ctrl+C before you use another command.

To start Tela without anyone typing the passphrase, put it in a file outside `tela-data` that only Tela's user can read, and add `--passphrase-file <file>`.

## 8. If the internet goes down

**Keep selling.** Tela signs and saves each receipt as usual, and you can print it and give it to the customer. It sends them by itself, in order, once the connection is back. You can also open a day without a connection, which can take about a minute.

- **Show your user that receipts are waiting.** The status has how many, in `queue.waiting`, and why, in `queue.problem`.
- **Closing the day needs a connection.** So the longest a shop can sell without one is the longest a day may stay open, which ZIMRA sets. `secondsLeft` in the status counts down to it. After that, ZIMRA's rules allow no receipts until the connection is back and the day is closed. If you only have a connection now and then, use it to close the day and open a new one.
- **Don't close the day in ZIMRA's portal while receipts are waiting.** ZIMRA then refuses them.
- **Don't delete `tela-data` or change the computer's clock.** The waiting receipts exist nowhere else.

## 9. If something goes wrong

- Every refusal from the service has a `code` and a `message` that says what to do. `openapi.json`, beside the program, describes every call and answer.
- `./tela status --device 321` asks ZIMRA where the device stands, and checks your clock.
- To get help, [open an issue](https://github.com/cbalufu/tela-fiscal/issues). This writes a file that you can attach, without names, amounts, taxpayer numbers or keys. Look through it first:

  ```
  ./tela support-export --device 321 --output support.json
  ```

- Never share the activation key, the passphrase, the token or the `tela-data` folder.
- Report a security problem [privately](https://github.com/cbalufu/tela-fiscal/security/advisories/new), not in an issue.
