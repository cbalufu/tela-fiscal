# Making a release

Only the maintainer releases. The **Release** workflow makes a **draft**, which nobody else sees. Nothing is public, not even the version tag, until the maintainer publishes that draft.

1. Run the test day on ZIMRA's test system: `tela test-day`, then once more with `--second-currency ZWG`. Tests alone don't prove that ZIMRA accepts the receipts. Add what it showed to [fdms-behaviour.md](fdms-behaviour.md), and to section 13 of DESIGN.md if it settles a question.
2. Set the version in the main `Cargo.toml` and in `crates/service/openapi.json`, run `cargo check`, and write `packaging/release-notes.md`. Say what was tried with ZIMRA and what wasn't, without taxpayer details, device numbers or receipt links. Update SECURITY.md if another version is supported now. Merge that.
3. On the Actions page, choose **Release**, then **Run workflow** on `main` with **Make a draft release** ticked. It tests, builds and tries both downloads first. It stops if that version was released already, or if there is a draft of it. Delete an old draft to make it again.
4. Download a file from the draft, and follow the [guide](getting-started.md) with it.
5. Publish the draft. GitHub then makes the tag, on the commit that was built. It stays marked as a pre-release while Tela is for the test system only.

**From `v0.1` on, never edit a migration that was released.** Tela refuses to open a database whose migrations have changed. Add a new one instead.

To get the downloads without a draft, run the workflow without the tick. They stay on its page for 3 days.
