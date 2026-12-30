# Making a release

Only the maintainer releases. A version tag builds the downloads and puts them in a **draft**. Nothing is public until the maintainer publishes that draft.

## Before `v0.1`

- [ ] The whole test day has passed on ZIMRA's test system, with the build that will be released (DESIGN.md, milestone 3): `tela test-day`, then once more with `--second-currency ZWG`.
- [ ] What it settled is in section 13 of DESIGN.md. If it changed anything that is signed, there are new vectors, and the test day has been run again.
- [ ] These no longer say that Tela hasn't been run against FDMS: README.md, the status in DESIGN.md, and CONTRIBUTING.md.
- [ ] SECURITY.md says which version is supported.
- [ ] `packaging/release-notes.md` has the result. The release stops while it still says `FILL IN`.

## Every release

1. Run the test day again. Tests alone don't prove that ZIMRA accepts the receipts.
2. Set the version in the main `Cargo.toml` and in `crates/server/openapi.json`, run `cargo check`, and write `packaging/release-notes.md`. Merge that.
3. Tag that commit on `main` and push the tag:

   ```
   git tag v0.1.0
   git push origin v0.1.0
   ```

4. The **Release** workflow tests, builds and tries both downloads, then makes the draft. It stops if the tag isn't the version in `Cargo.toml`.
5. Download both files from the draft, and follow the [guide](getting-started.md) with one of them.
6. Publish the draft. It stays marked as a pre-release while Tela is for the test system only.

**From `v0.1` on, never edit a migration that was released.** Tela refuses to open a database whose migrations have changed. Add a new one instead.

To get the downloads without releasing anything, run the **Release** workflow by hand from the Actions page. They stay there for 3 days.
