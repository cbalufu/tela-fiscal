# Tela

Open-source fiscalisation middleware for Zimbabwe's FDMS. Applications send an invoice and get back a valid fiscal receipt, without dealing with hashing, signing, receipt chains or fiscal days.

*Tela* means "to pay tax" in Tonga.

> **Not ready for use.** Tela has no connection to the real FDMS yet, and this code has only been run against a fake one. Tela is not affiliated with or endorsed by ZIMRA, and using it is not ZIMRA approval.

## What works today

`crates/core` is a Rust library with no network, disk or clock. It covers:

- receipt signing strings, hashes and the chain between receipts
- tax and totals, and a check against FDMS's rules before a receipt takes a number (**provisional**: how FDMS rounds is not confirmed)
- fiscal counters, derived from receipts
- fiscal day signing strings and hashes (**provisional** for a day with both several currencies and several taxes)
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

The app has to supply the connection to FDMS for now. `crates/fake-fdms` stands in for it in tests.

[DESIGN.md](DESIGN.md) has the full plan and the open questions. [`vectors/`](vectors/README.md) has test data that any language can use, including which of ZIMRA's published samples are wrong and why.

## Build and test

Needs Rust 1.89 or later, and a C compiler for the SQLite that is built in.

```
cargo test
```

## Licence

[Apache-2.0](LICENSE)
