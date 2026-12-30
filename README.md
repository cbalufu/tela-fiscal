# Tela

Open-source fiscalisation middleware for Zimbabwe's FDMS. Applications send an invoice and get back a valid fiscal receipt, without dealing with hashing, signing, receipt chains or fiscal days.

*Tela* means "to pay tax" in Tonga.

> **Not ready for use.** Only the signing rules are built, and they have not been run against FDMS yet. Tela is not affiliated with or endorsed by ZIMRA, and using it is not ZIMRA approval.

## What works today

`crates/core` is a Rust library with no network, disk or clock. It covers:

- receipt signing strings, hashes and the chain between receipts
- fiscal counters, derived from receipts
- fiscal day signing strings and hashes (**provisional**: ZIMRA's own samples contradict the written rules)
- ECDSA P-256 signatures, in both encodings that key stores use
- QR code text and the printed verification code

[DESIGN.md](DESIGN.md) has the full plan and the open questions. [`vectors/`](vectors/README.md) has test data that any language can use, including which of ZIMRA's published samples are wrong and why.

## Build and test

Needs Rust 1.88 or later.

```
cargo test
```

## Licence

[Apache-2.0](LICENSE)
