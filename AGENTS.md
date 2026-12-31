# Working on Tela

Read [DESIGN.md](DESIGN.md) first. Section 2 lists the rules that must never break, and section 13 lists what is still unknown about FDMS.

- **Do not change signing code to make a ZIMRA sample pass.** Five receipt samples and both fiscal day samples contain errors. See [`vectors/README.md`](vectors/README.md).
- **Do not add or change a vector without a source** that someone else can check.
- **Do not guess about FDMS.** If the spec doesn't say, add an open question to DESIGN.md with the evidence you have.
- **Use only the sources in section 14 of DESIGN.md.** No code, keys, documents or data from an employer or client.
- **Findings from the maintainer's earlier work** go in without device numbers, serials, taxpayer details, receipts or keys.
- `core` stays free of network, disk, clock, `unsafe` and floating point.
- Check values when they are built, and give each its own type. See `crates/core/src/types.rs`.
- **Keep dependencies few.** Say in the pull request why a new one is needed. SQL is written by hand: no ORM, query builder or migration library, and values always go in as bound parameters.
- **`crates/fake-fdms` follows the spec, not the engine.** If a test fails, find out what the spec says before changing either. Say so where the spec is silent.
- **What a database must do** is in `crates/engine/src/storage/mod.rs`. Numbering and signing rules stay in `device.rs`, never in one database's code.
- A field added to `Content` in `receipt.rs` must be left out when it is empty, or a retry from before an upgrade looks like a different receipt.
- **The API is described in `crates/service/openapi.json`**, written by hand. Change it together with the code: the tests compare the addresses, the error codes and every answer.
- **Never contact FDMS in a test**, not even its test system. Use `crates/fake-fdms`.
- Never put private keys, activation keys, API tokens or buyer details in code, logs, errors or tests.

Before pushing:

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

If you changed `amounts.rs` or `counters.rs` in `core`, run the proofs too. They take a few minutes:

```
cargo install --locked kani-verifier --version 0.69.0
cargo kani setup
cargo kani -p tela-fiscal-core -Z stubbing -j --output-format terse
```

A proof that fails or runs out of time has not passed. Fix the code or the proof. Don't shrink what it covers without saying so in section 11 of DESIGN.md.
