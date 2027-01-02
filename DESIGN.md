# Tela design

**Tela** (`tela-fiscal`) is open-source fiscalisation middleware for Zimbabwe's FDMS. It works from any programming language. It is not affiliated with or endorsed by ZIMRA.

*Tela* means "to pay tax" in Tonga.

- **Status:** `core` is built (milestone 1), including the checks before a receipt takes a number. The engine numbers, signs and saves receipts in SQLite, sends them in order and closes days. The real connection, with registration, certificates and mutual TLS, is built, and so are the local HTTP API and the command line. On 30 December 2026 the command line registered a device on ZIMRA's test system and ran three whole days there (milestone 3). On 31 December a whole day ran there through the API, and on 1 January 2027 from an Android phone, which also renewed its certificate and sent ten receipts that had waited for five hours. Recovery has only been tested against a fake FDMS. Signing keys in a Windows TPM are built, but no real TPM has signed for FDMS yet.
- **Spec used:** ZIMRA Fiscal Device Gateway API v7.2 ([public download](https://www.zimra.co.zw/downloads/category/9-domestic-taxes?download=3807:fiscalisation-apidocumentation)). "§" below means a section of that document.
- **Items marked OPEN** must be settled against the spec, the Swagger page or the test environment before the code that depends on them is written. They are listed together in section 13.

## 1. Purpose

Applications should be able to send an invoice and get back a valid fiscal receipt without knowing about hashing, signing, receipt chains, fiscal days or certificates.

There is one engine, delivered two ways:

| Target | Delivery | Works without internet |
|---|---|---|
| Windows and Linux tills, servers | Background service with a localhost HTTP API | Yes |
| Android and iOS | Same engine compiled into the app, through bindings | Yes |
| Browser-only apps, shared PHP hosting | Call a Tela service hosted elsewhere | No |

### In scope

Device registration, certificates and renewal, fiscal day open and close, receipts, credit notes, debit notes, counters, signing, QR data, queueing, recovery.

### Out of scope

Invoicing, stock, accounting, receipt layouts and printer drivers. Tela returns the data to print; the POS prints it.

### Who decides what

Agreed with the maintainer on 30 December 2026.

- **Tela does what ZIMRA requires for a valid receipt:** checks, numbering, signing, sending, fiscal days, counters and certificates.
- **The app decides the business side:** prices, products, customers, which tax applies, when to refund, and how receipts look.
- **Tela never guesses for the app.** It refuses a bad receipt and says why. It doesn't quietly fix one, or issue a credit note by itself.
- **The app closes the day.** Tela only warns when a day is close to ZIMRA's limit, as §9 requires.

## 2. Rules that must never break

1. **One engine per fiscal device.** Two processes must never sign for the same device. Take the device lock (section 8.6) and refuse to start without it.
2. **Save before sending.** A receipt is numbered, signed and committed to disk in one transaction before any network call.
3. **Never reuse or skip a receipt number.**
4. **Never re-sign or alter a saved receipt.** ECDSA signatures can differ each time, and the QR code depends on the signature. Retries send the stored bytes.
5. **Never use floating point for money.** Use integer cents and a decimal type for prices and quantities.
6. **Validate before numbering.** A bad receipt must be refused before it takes a number, because a Red receipt blocks the automatic day close.
7. **Take tax rates from FDMS config.** Never hard-code them.
8. **Never log or export private keys, activation keys or API tokens.**
9. **If state is uncertain, stop signing** and say why.

## 3. Structure

```
tela-fiscal/
  crates/
    core/       tela-fiscal-core     pure logic, no network, disk or clock
    engine/     tela-fiscal-engine   storage, queue, FDMS client, recovery
    service/    tela-fiscal-service  devices, the calls about them, sending in the background
    server/     tela-fiscal          HTTP and the token in front of it, and the command line
    windows-key/ tela-fiscal-windows-key  signing with a key in a Windows TPM; empty elsewhere
    ffi/        tela-fiscal-ffi      the service inside an Android app, and its Kotlin library; Swift (later)
    fake-fdms/                       fake FDMS server for tests
  vectors/                           test data, readable from any language
  DESIGN.md  AGENTS.md  SECURITY.md  CONTRIBUTING.md  LICENSE
```

Dependencies point one way: `server` and `ffi` use `service`, `service` uses `engine`, and `engine` uses `core`. `server` also uses `windows-key`, which uses `core`. Only `ffi` and `windows-key` have `unsafe` code, in one file each.

The command is `tela`. The same program is also installed as `tela-fiscal`; use that name in scripts and service files, in case another tool owns `tela`.

### Suggested building blocks

| Need | Suggestion |
|---|---|
| HTTP server | **Used:** `httparse` and one thread per connection, in about 350 lines. The engine blocks and callers are few, so an async server such as `axum` would only add crates |
| HTTP client and TLS | **Used:** `ureq` with `rustls` and `aws-lc-rs`. The engine makes one call at a time, so it needs no async runtime |
| Storage, SQLite | `rusqlite` |
| Storage, Postgres | `tokio-postgres` |
| Storage, SQL Server | **OPEN:** `tiberius` or `mssql-tds`, see section 8.5 |
| Storage, MySQL | `mysql_async` |
| Decimals | `rust_decimal` |
| Hashing and P-256 | `sha2`, `md-5`, `p256` |
| CSR and certificates | **Used:** `x509-cert` |
| Mobile bindings | **Used:** `jni`. An app makes the same calls as over HTTP, so there are only three functions to bind, too few for `uniffi` |
| Randomised tests | `proptest` |
| Proofs | **Used:** `kani`, a separate tool. It is not a dependency, and nothing it needs is in a build |

## 4. Core types

Use separate types so that values can't be mixed up: `Cents(i64)`, `TaxPercent`, `TaxId`, `DeviceId`, `FiscalDayNo`, `ReceiptCounter`, `ReceiptGlobalNo`, `Currency`, `FiscalHash`.

## 5. Signing rules

### 5.1 Receipt (§13.2.1)

Join these with no separator, then take the SHA-256:

| # | Field | Format |
|---|---|---|
| 1 | deviceID | Plain integer |
| 2 | receiptType | `FISCALINVOICE`, `CREDITNOTE` or `DEBITNOTE` |
| 3 | receiptCurrency | Uppercase ISO code |
| 4 | receiptGlobalNo | Plain integer |
| 5 | receiptDate | `YYYY-MM-DDTHH:mm:ss`, local time |
| 6 | receiptTotal | Cents, negative for credit notes |
| 7 | receiptTaxes | Tax lines, see below |
| 8 | previousReceiptHash | Base64; left out for the first receipt of a fiscal day |

Each tax line is `taxCode`, `taxPercent`, `taxAmount`, `salesAmountWithTax`, joined with no separator:

- Amounts are in cents.
- The percentage always has two decimals: `15.00`, `14.50`, `0.00`.
- If the tax has no percentage (exempt), that field is empty.
- If there is no tax code, that field is empty.
- Sort by taxID, then by taxCode. An empty code sorts first.

### 5.2 Fiscal day (§13.3.1)

Join `deviceID`, `fiscalDayNo`, the date the day was **opened** (`YYYY-MM-DD`) and the counter lines, all uppercase.

Each counter line is the counter type, currency, tax percentage **or** money type, and value in cents. Leave out counters that are zero. The written sort order is type, then currency alphabetically, then taxID or money type.

ZIMRA's own sample puts currency last, but FDMS follows the written order. The sample's stray `L` is a typo. See section 13.

### 5.3 Signature

- Prefer ECDSA P-256 with SHA-256; RSA 2048 with SHA-256 is the alternative. `core` supports both.
- Hash **once**. Most libraries hash internally when given a message, so passing them an existing hash can hash it twice. Test this explicitly.
- ECDSA signatures are sent as DER, which FDMS accepts. The spec doesn't say which it wants. Android and Apple normally return DER; Windows CNG and TPMs return raw values. `core` converts between them.
- `core` checks every new signature against the signer's own public key, so a signer that hashes twice is caught before the receipt takes a number.

### 5.4 QR code (§11)

`qrUrl` from config, then `/`, then:

| Part | Format |
|---|---|
| deviceID | 10 digits, zero-padded |
| receiptDate | `ddMMyyyy` |
| receiptGlobalNo | 10 digits, zero-padded |
| QR data | First 16 hex characters of the MD5 of the device signature, uppercase |

The printed verification code is the same 16 characters in groups of four, such as `4C8B-E276-6333-0417`.

The spec describes the MD5 input as the hexadecimal signature. Read this as the raw signature bytes, not the hex text. A published test-mode receipt matches the raw bytes and not the hex text. Receipts from the earlier client, made this way, showed as valid on ZIMRA's site.

### 5.5 Tax and rounding

`core` works out the tax and totals itself, so an app can't send a tax that doesn't match its lines. The app gives each line's total and its tax ID; the rate comes from FDMS config.

- **Line total:** price × quantity, rounded to the cent. ZIMRA's own sample invoice (§10.1) prints 0.555 × 1081.08 = 599.9994 as 600.00.
- **Tax:** once for each tax, on the sum of its lines, never line by line. Prices with tax: sum × rate ÷ (100 + rate). Prices without tax: sum × rate ÷ 100.
- Halves round away from zero. The spec doesn't say how to round. FDMS accepted 3.00 without tax at 15.5%, which is exactly 46.5 cents of tax, as 0.47. **OPEN:** how big a difference FDMS accepts, so that doesn't show that 0.46 would be refused. All rounding goes through one function, `divide` in `amounts.rs`. See question 9.

At 14.5%, 15% and 15.5%, tax on prices that include it never lands exactly on half a cent. There, the choice only affects line totals and prices without tax.

## 6. Test vectors

`vectors/receipts.json` holds the data. **ZIMRA's published samples can't all be used as they are.** Each hash was recomputed, and this is what reproduces it:

| Sample | Hash reproduced by | Use as a test? |
|---|---|---|
| Credit note 2 | The documented rules exactly | **Yes** |
| Fiscal invoice 1 | An extra space before the previous hash | No |
| Fiscal invoice 2 | Only the taxes, a space and the previous hash; fields 1 to 6 are missing | No |
| Credit note 1 | An extra space after the total | No |
| Debit note 1 | An extra space after the total | No |
| Debit note 2 | An extra space inside the time | No |
| Fiscal day | A stray `L` in `USDLCASH`, with counters out of the documented order | No |

A receipt published by an npm package, which says it came from its test mode, also matches the documented rules exactly. That makes two clean receipt vectors and no clean fiscal day vector.

The spec has two more samples, both of what FDMS signs in reply. The receipt one (§13.2.2) matches its rules exactly and is used as a test. The fiscal day one (§13.3.2) has the same stray `L`, and orders the money counters differently from the sample in §13.3.1, so the two day samples contradict each other.

`vectors/zimra-samples-with-errors.json` keeps the five faulty receipt samples with the text that reproduces each hash, and a test proves that they are faulty.

**Never add spaces to the code to make a ZIMRA sample pass.** Get more vectors from receipts that the test environment has accepted, and get a fiscal day vector as early as possible.

A vector may only be added or changed with evidence of where it came from.

## 7. FDMS behaviour to design around

### 7.1 Connection

- Test: `https://fdmsapitest.zimra.co.zw` (Swagger at `/swagger/index.html`)
- Production: `https://fdmsapi.zimra.co.zw`
- `verifyTaxpayerInformation`, `registerDevice` and `getServerCertificate` need no client certificate. Treat the rest as needing mutual TLS with the device certificate.
- Every request carries the device model name and version headers. The headers are `DeviceModelName` and `DeviceModelVersion`. §4 of the spec calls the second one `DeviceModelVersionNo`, which is wrong. Paths look like `POST /Device/v1/{deviceID}/SubmitReceipt` and `POST /Public/v1/{deviceID}/RegisterDevice`.
- Calls time out after 30 seconds (§7.4). Tela waits up to 60 for the whole answer.
- FDMS's own certificate is checked against Mozilla's list of authorities, which is built into Tela. The list has to be kept up to date with releases.
- FDMS accepts only the latest certificate it issued to a device, and answers 401 to an older one, although the TLS connection succeeds. The earlier client found this.

### 7.2 Two operating modes

FDMS config says which mode a device is in, and only a ZIMRA officer can change it (§4.4). Model them separately.

| | Online mode | Offline mode |
|---|---|---|
| Sends | Each receipt | Files of receipts, up to 3 MB each |
| Calls | `openDay`, `submitReceipt`, `closeDay`, `getStatus` | `submitFile`, `getFileStatus` |
| Internet drops | Keep signing, queue, send later in order | Expected; send files later in order |
| ZIMRA signature on each receipt | Yes | No |

**An online device can keep working during an outage** (§2.2 and §9). The open-day message may be delayed too, but it must arrive before any receipt from that day.

Version 1 supports online mode, including outages. Offline mode comes later.

**An outage can last as long as the day may.** An online device must have a connection to close its day (§2.2), a new day can't open before that (§4.6), and no receipt may be issued after `taxPayerDayMaxHrs` (§9). So a shop that is still offline when its day reaches that limit has to stop selling until the connection is back. Then the queue is sent, the day closes and the next one opens, with nothing lost. A shop that loses its connection before closing in the evening can reach the limit the next morning. The maintainer decided on 1 January 2027 that Tela stops there, and doesn't close the day on its own. Whether ZIMRA allows anything else is question 20.

While receipts are waiting, the day must not be closed by hand in ZIMRA's portal, because FDMS then refuses them (question 15).

### 7.3 Numbers

- `receiptCounter` restarts at 1 each fiscal day.
- `receiptGlobalNo` keeps going for the life of the device. It may only restart at 1 on the first receipt of a day.
- Receipts are sent one at a time, in order.
- Each receipt must be dated later than the device's last one, even across fiscal days (RCPT030, Red). Dates hold only whole seconds, so a device can issue one receipt a second.

### 7.4 Retrying is safe

Sending the same device ID, global number and hash again returns the original receipt ID and ZIMRA signature (§4.7). After a timeout, send the stored receipt again unchanged.

### 7.5 Accepted doesn't mean valid

| Colour | Meaning | Day can close automatically |
|---|---|---|
| None | Valid | Yes |
| Yellow | Minor problem, such as a wrong date | Yes |
| Grey | An earlier receipt is missing; rechecked when it arrives | No |
| Red | Major problem, such as a bad signature or wrong total | No |

A day blocked by Red receipts may need a manual close by the supplier in ZIMRA's portal, or by a ZIMRA officer (§2.3). To keep this rare, `core` checks a receipt against §8.2.1 before it takes a number, and reports every problem at once.

| Rules | Kept by |
|---|---|
| RCPT014, 016, 018, 021, 022, 024, 025, 028, 033 to 036, 039 to 042, 047, 048 | `ReceiptDraft::check` |
| RCPT015, 017, 019, 023, 026, 027, 029, 037, 038, 043 | Can't happen: the types don't allow it, or `core` works out the value |
| RCPT020, 030 | `sign` and `receipt_date` in `core` |
| RCPT011, 012, 013, 032 | The engine, from its own records. An invoice number used on another device can't be seen |
| RCPT010, 031 | Not checked. FDMS's currency list and clock tolerance aren't in its config |

Some of these surprise people:

- **A price of zero is Red.** Show a free item as a sale at its price, with a discount line for the same amount.
- **A receipt to the taxpayer's own TIN** is accepted, but then the day won't close. The earlier client found this. `core` refuses it.
- RCPT014 and RCPT041 are only Yellow, but §9 forbids issuing receipts then, so `core` refuses those too.

### 7.6 Fiscal day

```
Closed --openDay--> Opened --closeDay--> CloseInitiated --> Closed
                       ^                       |
                       |                       v
                       +----- fix, retry -- CloseFailed
```

Closing is asynchronous, so poll `getStatus`. The longest a day may stay open comes from `taxPayerDayMaxHrs` in config; warn before it is reached.

### 7.7 Counters (§6)

By currency: sales, credit notes and debit notes, each by tax, plus the tax on each, plus the balance by money type. Credit note values are negative. Counters reset when the day closes.

Always derive counters from the stored receipts, and check them against the running totals before closing.

## 8. Engine

### 8.1 Submitting a receipt

1. Check the idempotency key. If it was used before, return the earlier result. If the same key arrives with different content, return an error.
2. Check the clock, the open day and the certificate.
3. Check the receipt against the FDMS rules (section 7.5).
4. In one transaction: assign numbers, compute the hash, sign, update the counters, save, add to the queue. Steps 1 to 3 read the records inside the same transaction, so nothing can change between a check and the save.
5. Return the receipt data to the app. It can be printed now.
6. Send from the queue in order, and store the response.

If signing fails in step 4, roll everything back so that no number is lost.

If the save itself fails, the database may or may not have kept it. The engine stops, and has to be opened again to find out what is there. The app then repeats the call with the same key, and gets either the saved receipt or a new one.

A credit or debit note names its original by device, day and global number. FDMS's own ID for the original isn't known while that receipt is still in the queue.

### 8.2 Receipt states

`queued` → `sending` → `accepted`, `accepted_with_errors` or `needs_attention`

Validation failures never get a state, because they never get a number.

- A receipt is marked `sending` before the call, and stays so until FDMS gives a final answer. An outage, a timeout or a refusal that isn't about the receipt doesn't change it, because FDMS may have it.
- `needs_attention` means that FDMS refused the receipt itself: status 400, or `RCPT02`. Nothing after it is sent, because receipts can't be skipped (§9). Someone has to look at it, and can have the same bytes sent again.
- **A lost answer to `openDay`** needs care. FDMS doesn't recognise a repeat, and answers `FISC01`. The engine then asks `getStatus` whether the day that is open is this one.
- **FDMS's code isn't always in `errorCode`.** The earlier client has seen it only inside the message text, so the engine looks there too.
- **A red or grey receipt is easy to miss**, because FDMS stores it and answers with success. `tela serve` logs it, and the status lists it until the day is closed.

#### Closing a day

1. Everything in the queue has to be sent first.
2. Ask `getStatus`. Without an answer nothing changes, so trying to close during an outage doesn't stop sales.
3. Check the day's receipts and totals, sign the close and save it. From here the day takes no receipts.
4. Send it, then ask `getStatus` until FDMS has decided. After a crash or a lost answer, `getStatus` says whether the saved request has to be sent again.
5. If FDMS refuses or fails the close, the day takes receipts again (§4.7), and the next attempt is counted and signed afresh.

A day that was closed by hand in ZIMRA's portal is marked closed here too, as long as nothing was left in the queue.

### 8.3 Starting up

1. Take the device lock.
2. Check the schema version (section 8.7), then the database, and recompute the chain for the current day.
3. Before the first message is sent, compare the last global number and day number with `getStatus`. FDMS's numbers are compared with the last ones **sent**, not the last ones issued: a restored backup may already have used the missing numbers again. After a day closed by hand, FDMS can report a lower number than it has, so a lower one proves nothing. For the same reason, registering a device that other software used before can be given the last number it issued, and the higher of the two counts.
4. **FDMS is ahead of the local database:** a backup was probably restored. Block signing and explain how to recover. The block is saved, so it outlasts a restart without a connection. It goes when the numbers agree.
5. **The local database is ahead:** normal after an outage. Resume the queue.

### 8.4 Clock

If the clock has not passed the last receipt's date, date the new one a second after it. Block signing if that would put it more than 60 seconds ahead of the clock. `core` does this in `receipt_date`. `Connection::clock_difference` compares it with FDMS's `Date` header at each answer. The app has to warn on large differences.

**More than five minutes ahead of FDMS, Tela opens no day and issues no receipt.** A wrong date can't be taken back once it is signed, and once the clock is set right, nothing can be signed until real time has caught up. Before refusing, Tela asks FDMS for the time again. Without an answer it doesn't refuse, because a shop has to be able to sell offline. It then sells for a minute before it asks again, so that an outage doesn't slow every sale down. The limit is Tela's choice and can be changed: what FDMS allows is question 19.

### 8.5 Storage

The engine reaches storage through one internal interface. Tela supports a fixed set of databases, built in this order:

| Database | For | Status |
|---|---|---|
| SQLite | One till, server or phone. Needs nothing installed and works offline | Default, built first |
| Postgres | A hosted Tela, or a business that already runs it | Second |
| Microsoft SQL Server | A business that already runs it | Third |
| MySQL | A business that already runs it | Fourth |

MariaDB is close to MySQL but not the same. **OPEN:** support it only if it passes the same tests.

A till that has to work offline should use SQLite. With a server database, losing the connection to it stops signing.

Every database has to keep these rules. One shared set of tests checks them and runs against each supported database:

- **Save before sending.** Everything in step 4 of section 8.1 is saved in one transaction, or none of it is. Once saved, it survives a crash or power cut, so settings that confirm a save before it is on disk are not allowed.
- **No repeats.** The database itself refuses a second receipt with the same global number, or the same idempotency key, for one device. Keys are compared byte by byte, because SQL Server and MySQL usually ignore upper and lower case.
- **Saved receipts don't change.** Only their state and FDMS's response are updated.
- **The database refuses mistakes too.** Triggers and constraints turn away a number out of order, a change to a saved receipt, a deleted receipt and a second open day, even if the engine asks for them.
- **If the database can't be reached, stop signing.** Never fall back to memory or a second store.

**Hand-written SQL, no ORM.** Tela keeps its dependencies few:

- Each database has its own SQL, written by hand, and one driver crate. There is no ORM, query builder or migration library.
- Values always go in as bound parameters, never joined into the SQL text.
- Each driver is a Cargo feature, and only `sqlite` is on by default. A till built with SQLite contains no code for the others.

**Tela's tables:** `tela_info`, `registrations`, `certificates`, `devices`, `fiscal_days`, `receipts`, `counters`, `queue`, `idempotency_keys`, `config_history`, `events`. Keep the exact request and response for each receipt. The request is the record: the date, taxes and payments are read back from it, not from copies in other columns.

- SQLite uses a file of its own, in WAL mode with full sync.
- On Postgres and SQL Server, the tables sit in a schema named `tela`, and can share a database with the app. MySQL has no separate schemas, so they get a database named `tela` on the same server. Tela never reads or changes anything outside it, and its login needs no rights there. Apps use the API and never write to Tela's tables.
- On MySQL, every table uses InnoDB, and Tela turns on strict mode for its own connections, so a value that doesn't fit is refused instead of cut short. At startup it checks that the server writes each commit to disk (`innodb_flush_log_at_trx_commit=1`), and refuses to run if not.
- Connections to another machine are encrypted, and the server's certificate is checked. Never log the database password.

**SQL Server crate.** Choose when that work starts. As of December 2026:

- `tiberius` 0.13 (September 2026) is widely used, works with `rustls` and is tested on SQL Server 2017 to 2022. It was its first release in two years. It brings in about 115 crates.
- `mssql-tds` 0.5 (November 2026) comes from Microsoft. It is new and changing quickly, and needs OpenSSL on Linux. It brings in about 140 crates.
- `tiberius` needs TCP, which SQL Server Express leaves off by default. The setup guide has to cover this.

### 8.6 Device lock

A file lock works only on one machine. On a server database, two machines could try to run the same device, so the lock is kept in the database:

1. The device's row in `devices` holds the engine's ID, an expiry time and a **lock number**.
2. An engine takes the lock only if it is free or has expired, and adds one to the lock number. It then renews the lock regularly. Expiry uses the database's clock, never the machine's.
3. Every transaction that saves something for the device first checks that the lock number is still its own, and holds that row until it commits. If the number has changed, nothing is saved and the engine stops signing.

Step 3 is what keeps numbers safe. An engine that froze and woke up after another took over can't save a receipt, whatever it believes. Before sending from the queue it renews the lock. If both still send the same receipt, they send the same saved bytes, as in any retry.

SQLite uses the same lock number, plus a lock on a file beside the database (`.lock`). The system releases that when the process ends, so holding it proves that no other engine is running. The lock number therefore needs no expiry on SQLite, and a restart after a crash doesn't have to wait.

The file lock is an exclusive transaction on an empty SQLite file, because Rust's own file locks don't work on Android. Never delete the file while Tela is running.

Moving a device to another machine also needs its key. A key held in hardware can't move (section 9).

### 8.7 Migrations

Tela creates and updates its own tables. Nobody has to write migrations for them.

- Migrations are numbered, ship inside Tela and only go forward. Each supported database has its own set, with the same numbers. A released migration is never edited. `v0.1` is the first release.
- `tela_info` records which migrations have run, with a checksum of each. Tela refuses to start if one has changed.
- Tela **refuses to run on a schema newer than it knows**, so an old version can't damage newer data.
- A migration runs in one transaction, except on MySQL. It compares every saved request and hash with those from before, and rolls back if any has changed.
- It runs only when no engine holds a device lock, and raises every lock number, so an engine from before the migration can't save afterwards.

**On MySQL**, each table change is committed as it is made, so a migration can't be rolled back as a whole. Instead:

- It is a list of small steps. Each is recorded when done and is safe to run twice.
- If it stops partway, Tela refuses to start until `tela migrate` has finished the remaining steps.
- The chain check runs at the end. If it fails, Tela stays stopped and the operator restores the backup.

| | SQLite | Postgres, SQL Server and MySQL |
|---|---|---|
| When it runs | When Tela starts | Only when someone runs `tela migrate`. Until then, Tela refuses to start |
| Backup | Tela copies the database first | The operator makes it. `tela migrate` asks them to confirm |
| Login | Not needed | Can be a separate one, so the everyday login can't change tables |

Tela doesn't back up a server database itself. It may hold the app's data too, and backing it up needs rights that Tela shouldn't have.

**Restoring a backup is risky on any database.** Receipts signed since the backup are lost, but FDMS may already have them. Switching to a replica that was behind has the same effect. Section 8.3 catches this when online and blocks signing, so check with FDMS before signing again after a restore or switch.

## 9. Keys and certificates

All signing goes through one interface. Nothing outside it may assume the private key can be read.

```rust
pub trait Signer: Send + Sync {
    fn algorithm(&self) -> KeyAlgorithm;
    fn public_key_der(&self) -> Result<Vec<u8>, SignError>;
    /// Signs an existing SHA-256 digest. Implementations must not hash again.
    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Signed, SignError>; // ECDSA or RSA
    fn protection(&self) -> KeyProtection; // Hardware or Software
}
```

`Signed` holds an `EcdsaSignature` or an `RsaSignature`. `EcdsaSignature` can only be built with `from_der` or `from_raw`, so each backend has to say which encoding it returns. Plain bytes would leave that to be guessed.

| Backend | Order |
|---|---|
| Encrypted software key | First |
| Android Keystore | Second |
| Windows TPM (CNG) | Third |
| Linux TPM 2.0, PKCS#11 | Later |
| Apple Secure Enclave | Later |

- Mutual TLS uses the same key, so the TLS layer calls the `Signer` too.
- With an RSA key, Tela connects with TLS 1.2 only. TLS 1.3 wants PSS padding, but receipts need the older kind, so that is what a `Signer` makes. ECDSA works with both versions.
- TLS and the CSR always use DER for ECDSA too.
- The CSR is PKCS#10 in PEM. Its common name is `ZIMRA-<serial number>-<10-digit device ID>` (§4.2).
- Start renewing a month before expiry with `issueCertificate`, while no fiscal day is open. An expired certificate stops submission.
- **A certificate is checked before it is saved:** it must be for this device and this key.

**The Android Keystore key** is a P-256 key that the phone makes and never gives out. `KeystoreKey.kt` makes and opens it, and `keystore.rs` lets the engine sign with it.

- It goes in the phone's security chip (StrongBox) if there is one that can make the key and sign with it, or else in the secure part of the main processor. A phone with neither keeps it in Android itself, and Tela then reports `Software`.
- It may only sign, and only what is already hashed, because Tela hashes once by itself.
- A new key is tried out before it is used, so a key that can't sign doesn't cost an activation key. Making one never replaces another. The Keystore would.
- It doesn't ask for a fingerprint or an unlocked screen, because receipts are also sent in the background.
- **Uninstalling the app or clearing its data deletes it**, and it can't be moved to another phone. That is a lost key, as below. Tela's database must not be in Android's own backups either: a restored copy would have old records and no key. The Kotlin library keeps it in the folder that Android leaves out.

**The Windows key** is a P-256 key that Windows makes in the computer's TPM and never gives out. `crates/windows-key` makes and opens it through CNG.

- `tela register --key-store tpm` asks for it, and so does `tela serve --key-store tpm` for devices registered through the API. Without the option, Tela makes a key file as before. If every key in the folder is in the TPM, `tela serve` goes on with that, unless it gets a passphrase file.
- **No passphrase.** The chip protects the key, so a service can start without anyone typing. Anyone who can run programs as that Windows user can sign with it, but can't take the key away.
- It belongs to the Windows user who registered the device. `tela serve` has to run as the same one. A key for the whole machine would need an administrator.
- `device-<number>.key` is still in Tela's folder, but only says what the key is called. So a copy of the folder is worth nothing on another computer, and making a new key works the same as with a key file.
- A new key is tried out before it is used, and its name is saved before the device is tied to it. Making one never replaces another, since each gets a name of its own.
- A key can't be moved between a file and the TPM. Changing means registering again.
- **Clearing the TPM or installing Windows again deletes it.** That is a lost key, as below.
- Status reports `hardware` only if Windows says that its store is in hardware. A virtual machine's TPM says so too.

### Registering

1. `verifyTaxpayerInformation` shows who the device belongs to. It doesn't use up the activation key, so a wrong number is found here.
2. The person confirms, and the signing key is made and saved.
3. `registerDevice` sends the CSR. This uses up the activation key and ties the device to the signing key.
4. The certificate is saved before anything else is done.
5. The first call with it reads FDMS's last numbers, and Tela continues from there. The last day must be closed.

If the answer in step 3 is lost, trying again with the same signing key is safe. If FDMS then says `DEV02`, it had registered the device, and the activation has to be reset in ZIMRA's portal.

**The activation key** is only ever typed at a hidden prompt. It isn't accepted as a command option, because other programs can read those and shells save them. Tela doesn't store it, and it never appears in errors or debug output.

**The software key** is a P-256 key in a PKCS#8 file, encrypted with a passphrase of at least 12 characters (scrypt and AES). Only its owner can read the file on Linux and macOS; on Windows it gets the folder's permissions. The same goes for a new database and its backups, because receipts name buyers.

**A service that starts by itself** has no one to type the passphrase, so `tela serve --passphrase-file` reads it from a file. That suits a systemd credential or a Docker secret. Tela refuses a file that is in its own folder, or that every user of a Linux or macOS machine can read. This protects a stolen copy or backup of Tela's folder. It doesn't protect against someone who controls the machine or the service's account; only a key held in hardware does. All devices of one service share the passphrase.

**A lost key or passphrase** means registering again. After "Reset Device Activation" in ZIMRA's portal, and without the old key file in the folder, `tela register` makes a new key and carries on from the receipts that are there. This has only been tested against the fake FDMS.

- **OPEN:** what FDMS makes of receipts that were signed with the lost key and are still in the queue. It may find their signatures wrong, so send everything first if that is still possible.

## 10. Local API

`tela serve` runs it, for every device in the folder. A device that can't be opened doesn't stop the others: it is logged, and every call about it gets the reason. It is bound to `127.0.0.1` and described by [`crates/service/openapi.json`](crates/service/openapi.json), so any language can generate a client. Tests hold every answer to that file.

| Method | Path | Purpose |
|---|---|---|
| POST | `/v1/devices` | Register a device |
| GET | `/v1/devices/{id}/status` | Day, queue, clock, certificate and key protection |
| GET | `/v1/devices/{id}/config` | Tax rates, and the seller's details to print |
| POST | `/v1/devices/{id}/certificate/renew` | Renew the certificate |
| POST | `/v1/devices/{id}/days` | Open a day |
| POST | `/v1/devices/{id}/days/current/close` | Close the day |
| POST | `/v1/devices/{id}/receipts` | Submit an invoice, credit note or debit note |
| GET | `/v1/devices/{id}/receipts/{globalNo}` | Get a receipt and its state |
| POST | `/v1/devices/{id}/receipts/{globalNo}/send-again` | Send a receipt in `needs_attention` once more, unchanged |
| GET | `/v1/health` | Health check |

`POST /receipts` requires an `Idempotency-Key` header. Money is sent as strings, such as `"10.00"`, never as JSON numbers.

- **Sending** happens in the background, one thread for each device. After a failure it waits 2 seconds, then longer each time, up to a minute. A new receipt makes it try at once.
- **Opening a day** asks FDMS for the latest config first. If FDMS doesn't answer or is down or too busy, the last one saved is used.
- **A day near its limit** has `closeSoon` in the status, and `tela serve` logs it once. ZIMRA sets how many hours before the limit that is, in `taxpayerDayEndNotificationHrs`. The app shows it to the user, and closes the day.
- **Closing a day** answers 202 while FDMS is still checking. The app repeats the call until the answer is something else.
- **Registering** takes two calls. The first is refused with the taxpayer's name and TIN, and uses nothing up. The second repeats that TIN, which shows that someone looked.
- **Status** comes from Tela's own records, so it works offline.
- **Config** gives what §10.3 wants printed from getConfig, and every tax listed there. It is the open day's own copy, because receipts are checked against that one, or else the last one saved. It also works offline. Tela doesn't say which tax applies. A detail for printing that is missing or unreadable is left out, and never stops a receipt.
- **Renewing the certificate** needs the day closed, and none can open in the meantime. Status says when it is time, in `renewNow`; the app makes the call. The device then carries on with the new certificate, without starting Tela again. Only FDMS's refusal of the certificate (401) lets a device that is here already be registered again, with the same key. That is the way out if the answer to a renewal was lost and FDMS no longer takes the old certificate (question 16). Receipts that were waiting are then sent. Renewing has worked once on ZIMRA's test system. Registering again after a lost answer has only been tested against the fake FDMS.
- **If a save is uncertain** (section 8.1), the service answers `restart_needed` and stops with an error, so that a service manager starts it again.

Example response:

```json
{
  "state": "queued",
  "fiscalDayNo": 84,
  "receiptCounter": 12,
  "receiptGlobalNo": 432,
  "receiptHash": "...",
  "qrUrl": "https://...",
  "verificationCode": "4C8B-E276-6333-0417"
}
```

Errors have a stable `code`, a plain message, and the matching FDMS rule where there is one.

### Security

- Every call needs a token. The first `tela serve` makes it and saves it in `api-token`, which only its owner can read. On Windows it gets the folder's permissions. Delete the file and restart to get a new one.
- `Host` has to be `127.0.0.1` or `localhost` with the right port, and any `Origin` is refused, so web pages can't call the service.
- Requests are limited to 1 MB, 10 seconds to arrive, and 64 connections at a time.
- **Not built:** listening on another address. It needs an explicit setting and TLS.
- Buyer details are personal data. Keep them out of logs and support exports.

### Command line

All of these are built, for the test environment only. `test-day` does everything milestone 3 asks for in one go, and carries on with the same day if it is interrupted. It uses the highest tax rate it can, amounts that need rounding, and cash and card. `--second-currency` does the same in another currency, which tests the order of the counters.

Only one Tela can use a folder, so the other commands don't work while `tela serve` runs. `tela submit` uses the invoice number as the idempotency key, so the same file never gives two receipts. `tela support-export` leaves out buyers, items, amounts, invoice numbers, taxpayer and device numbers, because it may end up in a public issue.

```
tela register
tela open-day
tela submit --file receipt.json
tela status
tela renew
tela test-day
tela close-day
tela support-export
tela serve
```

## 11. Testing

| Layer | How |
|---|---|
| Core | Vectors, plus randomised tests for sorting, formatting and rounding |
| Rounding and day totals | Proofs, below |
| Engine | Fake FDMS that can time out, drop responses, reject, return Red or Grey, and fail a close |
| Crash safety | Kill the process at every step of 8.1, restart, and check the chain |
| Real FDMS | Manual run against the test environment before each release |
| Platforms | Same vectors on Windows, Linux and Android |
| Android Keystore | The Android check in an emulator, on every pull request. Emulators have no secure hardware, so a real phone before each release |
| Windows TPM | The same calls with Windows' software store, on every pull request. The TPM itself only where the machine has one, so a real computer before each release |

### Proofs

A test tries some values. A proof covers all of them. The ones in `crates/core/src/proofs/` run on every pull request, and [AGENTS.md](AGENTS.md) says how to run them:

| Proved | For |
|---|---|
| A line total is the nearest cent, with halves away from zero, and is refused only when it is too large to hold | Every price and quantity |
| So is tax added on top | Every amount and rate |
| So is tax inside a price. It is never refused, and never more than the price | Every amount and rate |
| A credit note rounds exactly like the sale it reverses | Every amount |
| A receipt moves each day total by exactly its own lines, and a refused receipt moves none | Any day so far, and any receipt with two tax lines and two payments |
| A counted receipt adds the same to the money totals as to the sales totals, and its payments all have the right sign | The same receipts |

What they don't show:

- **Whether FDMS rounds the same way.** They prove that the code does what section 5.5 says, not that section 5.5 is right. Question 9 is still open.
- **Longer receipts.** Two lines and two payments are the limit. The randomised tests cover more.
- **What they take on trust:** the processor's division, and the standard library's map. Each is replaced by a simple stand-in, because the real one is too big for the solver.
- **Signing order, storage and sending.** Tests cover those.

Property that must always hold: **after any crash, timeout or retry, there are no gaps or duplicates, and every hash links to the one before it.**

## 12. Milestones

1. **Core.** Both clean vectors pass, along with QR and counter tests.
2. **Android check.** Sign one receipt on a phone in airplane mode; the hash matches desktop. This proves the mobile route early. The app for it is in `crates/ffi/android/check`.
3. **Test environment.** Register, open, submit an invoice and a credit note, close cleanly. **Passed on 30 December 2026**, then again with two currencies, and again with tax at 15.5%.
4. **Service.** API, SQLite storage, queue, recovery, fake FDMS, crash tests.
5. **`v0.1` public release.** Test environment only, clearly labelled. [`docs/releasing.md`](docs/releasing.md) says what has to be true first.
6. **Android**, with Keystore. In four parts:
   1. Sign with a Keystore key. **Passed on 31 December 2026** on a Pixel with Android 17, with the key in its security chip. A run three hours later, in airplane mode, used the same key.
   2. Move what `tela serve` does with a device, apart from HTTP, to `service`, where `ffi` can use it too. An app then makes the same calls as over HTTP, described by the same `openapi.json`, without a network or a token. Where the keys are kept is for the caller to say.
   3. The Kotlin library: register, open, submit, close and status, with sending in the background. It is in `crates/ffi/android/tela`. On every pull request, an emulator runs a day against the fake FDMS: a sale, then a sale and a refund with the connection cut, the app stopped, and the close once the connection is back. Renewing the certificate was added later. **It worked with ZIMRA's test system on 1 January 2027**, from the phone of part 4, which then ran a whole day with the new certificate.
   4. A test day on ZIMRA's test system from a phone. **Passed on 1 January 2027** on a Pixel 6a with Android 17: three sales, one of them in airplane mode, a refund and the close. The app for it is in `crates/ffi/android/day`.
7. **Offline mode**, Windows TPM, iOS. Long outages in online mode came first. **They worked with ZIMRA's test system on 1 January 2027**: ten receipts waited on a phone for five hours, and FDMS accepted them all and closed the day. ZIMRA's own offline mode isn't started. The TPM is built. What it still needs is a test day on ZIMRA's test system from a real Windows computer with one.
8. **`v1.0`** after real use by outside testers.

Postgres, SQL Server and MySQL come after `v0.1`, in that order, and don't hold up the other milestones.

ZIMRA still has to approve sample documents before a taxpayer goes live. Using Tela is not approval.

## 13. Open questions

| # | Question | Settle with |
|---|---|---|
| 1 | Are ECDSA signatures DER or raw `r\|\|s`? | Test environment |
| 2 | Counter order: currency before taxID, as written, or as in the sample? | Test environment, closing a day with two currencies and two taxes |
| 3 | Is the `L` before the money type a typo? The sample has `USDLCASH` but `ZWLCASH`, which suggests it is. An existing client always adds an `L`. | Test environment |
| 4 | Are money types sorted by enum number or alphabetically? | Test environment, day with cash and card |
| 5 | Endpoint paths, methods and header names | Swagger |
| 6 | Is the QR MD5 taken over raw signature bytes? | Scan a test receipt |
| 7 | Recovery after a lost key | ZIMRA |
| 8 | How a Red receipt should be corrected | ZIMRA |
| 9 | Rounding method, and how much difference FDMS tolerates | Test environment |
| 10 | Licence | **Decided, 30 December 2026:** Apache-2.0. Closed-source POS apps can embed Tela, and it includes a patent grant |
| 11 | Can a note credit a receipt whose tax rate has since ended? RCPT036 wants the original's rate, but RCPT025 wants a rate valid on the note's own date | Test environment or ZIMRA |
| 12 | Must a buyer's TIN have exactly ten digits? The spec allows up to ten characters | Test environment |
| 13 | When a receipt is sent again, does the answer repeat its validation errors? If not, a Red receipt whose first answer was lost looks accepted, and shows up only when the day won't close | Test environment |
| 14 | What `receiptCounter` closes a day without receipts? The engine sends 0, following §9, which resets it to 0 | Test environment |
| 15 | What can be done about receipts left in the queue when their day was closed by hand? FDMS refuses them with `RCPT01` | ZIMRA |
| 16 | If the answer to `issueCertificate` is lost, does the old certificate still work? If not, the device is locked out until its activation is reset | Test environment |
| 17 | Which TLS versions and ciphers does FDMS offer? Tela needs TLS 1.2 with ECDHE and AES-GCM or ChaCha20, or TLS 1.3, and FDMS must ask for the certificate during the handshake | Test environment |
| 18 | Is the test environment's own certificate from an authority on Mozilla's list? | Test environment |
| 19 | How far ahead of FDMS's clock can a receipt be dated? Tela stops at five minutes | Test environment |
| 20 | What should a shop with an online device do when an outage outlasts the longest day? The spec lets it neither close the day nor issue receipts | ZIMRA |

### Evidence so far

[docs/fdms-behaviour.md](docs/fdms-behaviour.md) lists everything Tela itself has seen FDMS do, and how the open questions could be settled. This section also has what others report.

"The test day" is Tela's own run on ZIMRA's test system on 30 December 2026, on Linux. It registered a device that other software had used, with a new P-256 key, and continued from that software's last day and receipt. It opened a day and sent an invoice and a credit note in USD. FDMS accepted both without validation errors, and closed the day automatically. "The second test day", on the same date, did the same in USD and ZWG. Those two days used only the exempt and 0% taxes, and their closes had totals for cash only. "The third test day", still on that date, was in USD and ZWG with tax at 15.5% and an exempt line, and with totals for cash and card. FDMS accepted its six receipts without validation errors, and closed it automatically. "The earlier client" is the maintainer's own closed-source FDMS client, which has registered devices, sent receipts and closed days there. "zimra-fdms" is an MIT-licensed [TypeScript client](https://github.com/munashe-chivandire/zimra-fdms) whose README says it was checked against ZIMRA's test environment. We have not verified that claim.

| # | Status | Evidence | What Tela does |
|---|---|---|---|
| 1 | **Settled: DER** | On the test day, FDMS accepted two receipts and a day close that were signed with a P-256 key and sent as DER. Tela hasn't tried raw signatures. zimra-fdms reports that FDMS rejects those with RCPT020 | Sends DER |
| 2 | **Settled:** as written | On the third test day, FDMS closed a day automatically that had two currencies, two taxes, and both cash and card. Currency came before taxID and before money type. The sample's order gives another text. The earlier client uses the written order, and a day with two currencies closed automatically. That day had one tax, so both orders give the same text. The sample in §13.3.1 follows type, then taxID or money type, then currency. zimra-fdms uses the written order and reports successful closes, but doesn't say whether any had two currencies | Follows the written order |
| 3 | **Settled: a typo** | The earlier client adds no `L`, and its days closed automatically | Adds no `L` |
| 4 | **Settled for cash and card** | The earlier client closed a day with cash before card. §5.4.5 numbers the money types. The sample in §13.3.1 has cash before card, which is that order; the one in §13.3.2 has card first. zimra-fdms uses the numbers | Sorts by number |
| 5 | **Settled** for the calls version 1 needs | The earlier client uses the paths and headers in section 7.1. A copy of ZIMRA's Swagger file in zimra-fdms agrees | Not needed yet |
| 6 | **Settled: yes** | The published test-mode receipt matches raw bytes only. The earlier client's receipts showed as valid on ZIMRA's site, and so did all 12 of Tela's own from the test days | Uses raw bytes |
| 7 | Likely answer | "Reset Device Activation" in ZIMRA's portal, then register again. Written down for the earlier client, with no record of a test. On the test day, a device registered by other software was registered again with a new key, and its numbers carried on. Whether its activation had been reset first isn't recorded. Before the phone test day on 1 January 2027, it was reset in the portal, and the phone registered with a new key and new records, and carried on the numbers. Not tried with receipts still waiting | Registers again after a reset |
| 8 | Partly settled | A Red receipt is stored and can't be withdrawn. The day has to be closed in ZIMRA's portal, and a credit note reverses the receipt | Not needed yet |
| 9 | Open | The earlier client rounds halves away from zero, once per tax, and FDMS accepted its receipts. On the third test day it accepted tax worked out once for the sum of two lines (1.04, where rounding each line gives 1.05), and exactly 46.5 cents rounded up to 0.47. It also accepted a credit note's tax of -0.60. These show that Tela's rounding is accepted, not that another would be refused. The difference FDMS tolerates was not measured. On the fifth, it accepted line totals rounded to the cent from price × quantity, both down (1.99 × 0.333 as 0.66) and up (3.49 × 1.275 as 4.45). Exact half cents from price × quantity, and on a credit note, haven't been tried | Does the same, and expects line totals to match exactly |
| 11 | Open | Only the two rules, which contradict each other here | Refuses it, following RCPT025 |
| 12 | Open | The earlier client requires ten digits. ZIMRA's sample invoices print eight, nine and ten | Requires ten |
| 15 | Open | The product built on the earlier client signs them again in the next day, under the same global numbers. Tela never signs a saved receipt twice, so it doesn't | Leaves them in the queue |
| 17 | **Settled: they work together** | Tela connected with its certificate on the test day. Which version and cipher were used wasn't recorded | Offers TLS 1.2 and 1.3 |
| 18 | **Settled: yes** | Tela connected on the test day, and trusts only that list | Uses Mozilla's list |
| 19 | Open | The product built on the earlier client refuses to sign when its clock is more than five minutes ahead. That limit is its own choice, not ZIMRA's | Does the same (section 8.4) |

None of the open ones stops an ordinary day on the test system.

## 14. Where knowledge may come from

Only ZIMRA's public documents, the project's own test-environment results, what the maintainer learned from FDMS software they own, and openly licensed code used within its licence. No code, keys, documents or data from any employer or client.
