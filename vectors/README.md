# Test vectors

Data for checking an FDMS signing implementation in any language. Amounts and percentages are strings, so nothing passes through floating point. A `null` tax percent means exempt; a `null` previous hash means the first receipt of a fiscal day.

| File | Holds |
|---|---|
| `receipts.json` | Published data that follows the documented rules. An implementation must match all of it. |
| `zimra-samples-with-errors.json` | Samples in ZIMRA's spec whose published hash does **not** follow the documented rules. An implementation must match none of them. |

There is no fiscal day vector yet. Both of ZIMRA's fiscal day samples contain errors. FDMS has closed three days of our own, but their signing texts have the device's number in them, so they aren't published. [What Tela has seen FDMS do](../docs/fdms-behaviour.md) says what they showed.

## Where each vector came from

| ID | Source | What was checked |
|---|---|---|
| `zimra-credit-note-2` | ZIMRA Fiscal Device Gateway API v7.2, §13.2.1, CreditNote example 2 | Signing string and hash. Its tax lines add up to -40.00 and not the stated -40.35, so it tests hashing only. |
| `panierapp-test-mode-invoice` | README of [`@panierapp/zimra`](https://www.npmjs.com/package/@panierapp/zimra) 1.0.10 (MIT) | Signing string, hash, QR text and verification code. The code matches the MD5 of the raw signature bytes, and not of the hex or base64 text. The signature is 256 bytes long, the length of an RSA 2048 signature, so it says nothing about how ECDSA signatures are encoded. |
| `zimra-fdms-receipt-signature` | The same spec, §13.2.2 example | The hash that FDMS signs in reply to a receipt. |

## Adding a vector

Say where it came from, precisely enough for someone else to find it. A vector made by running our own code is not evidence. Remove buyer details, and never include a private key or activation key.
