# Tela

Open-source fiscalisation middleware for Zimbabwe's FDMS. Applications send an invoice and get back a valid fiscal receipt, without dealing with hashing, signing, receipt chains or fiscal days.

*Tela* means "to pay tax" in Tonga.

> **Not ready for use, and for ZIMRA's test system only.** On 30 December 2026, Tela ran its first three whole days there: it registered a device, and FDMS accepted its invoices and credit notes, with tax at 15.5% and in two currencies, and closed each day. On 31 December, it ran a whole day through the local API. The rest has only been tested against a fake FDMS. Tela is not affiliated with or endorsed by ZIMRA, and using it is not ZIMRA approval.

**[Getting started](docs/getting-started.md)** goes from the download to a first test receipt. From `v0.1` on, downloads for Windows and Linux are on the [releases page](https://github.com/cbalufu/tela-fiscal/releases).

## What works today

`crates/core` is a Rust library with no network, disk or clock. It covers:

- receipt signing strings, hashes and the chain between receipts
- tax and totals, and a check against FDMS's rules before a receipt takes a number (**provisional**: FDMS accepts how Tela rounds, but how big a difference it allows isn't known)
- fiscal counters, derived from receipts
- fiscal day signing strings and hashes
- receipt dates that are always later than the last, as FDMS requires
- ECDSA P-256 and RSA 2048 signatures, each checked before use
- QR code text and the printed verification code

`crates/engine` keeps receipts in a SQLite file, and sends them:

- each receipt is checked, numbered, signed and saved in one step, or not at all
- repeating a request with the same key returns the same receipt
- a process killed at any step loses and repeats nothing
- only one engine can use a device at a time
- the tables are created and updated by Tela

- receipts are sent one at a time in order, and sent again unchanged after a failure
- days are opened, closed and closed again if FDMS finds a fault
- signing stops if FDMS has receipts that the database doesn't, as after restoring an old backup

It also has the connection to FDMS: registering a device, its certificate and renewal, and HTTPS in which the device's own key proves who is calling. `crates/fake-fdms` stands in for FDMS in tests, over real HTTPS.

`crates/server` has the `tela` command, for ZIMRA's **test** system only. `tela serve` runs an HTTP API that any language on the same machine can use, and sends the receipts in the background:

```
cargo run -p tela-fiscal -- serve

curl http://127.0.0.1:8437/v1/devices/123/receipts \
  -H "Authorization: Bearer $(cat tela-data/api-token)" \
  -H "Idempotency-Key: sale-1001" \
  -d '{
    "type": "FiscalInvoice", "invoiceNo": "INV-1001", "currency": "USD", "taxInclusive": true,
    "lines": [{"name": "Bread", "hsCode": "19059090", "price": "1.10", "quantity": "2", "taxId": 3}],
    "payments": [{"type": "Cash", "amount": "2.20"}]
  }'
```

The answer has the QR code text and the verification code to print. `GET /v1/devices/123/config` gives the tax IDs and rates to choose from, and the seller's details for the receipt. [`openapi.json`](crates/service/openapi.json) describes every call.

The same can be done by hand. `tela help` lists all the commands:

```
cargo run -p tela-fiscal -- register --device 123 --serial SN-1 --model-name Server --model-version v1
cargo run -p tela-fiscal -- status --device 123
cargo run -p tela-fiscal -- test-day --device 123
```

`test-day` opens a day, issues two invoices and a credit note, and closes the day. The command asks for the activation key without showing it. Never put the key in the command itself.

On Windows, `register --key-store tpm` keeps the device's key in the computer's security chip (TPM) instead of a file with a passphrase. It hasn't been used with ZIMRA's system yet.

Android apps can have Tela inside them, with a Kotlin library that keeps the key in the phone's own key store. [Its README](crates/ffi/android/README.md) shows how to use it. A phone has done a whole day with it on ZIMRA's test system. A small [check app](crates/ffi/android/check/README.md) compares a phone's signed receipt with a computer's.

[DESIGN.md](DESIGN.md) has the full plan and the open questions. [What Tela has seen FDMS do](docs/fdms-behaviour.md) lists what is proven on ZIMRA's test system, and what isn't yet. [`vectors/`](vectors/README.md) has test data that any language can use, including which of ZIMRA's published samples are wrong and why.

## Build and test

Needs Rust 1.89 or later, and a C compiler for the SQLite and AWS-LC that are built in.

```
cargo test
```

## Licence

[Apache-2.0](LICENSE)
