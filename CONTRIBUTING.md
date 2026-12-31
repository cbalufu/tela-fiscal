# Contributing

Contributions are welcome. The maintainer, [cbalufu](https://github.com/cbalufu), decides what is merged. A pull request can be turned down even if it works, usually because it doesn't fit the plan or adds too much to look after.

## Before you write code

- **Small fixes:** open a pull request. This means typos, unclear docs, a missing test, or a bug whose fix doesn't change how Tela behaves otherwise.
- **Everything else:** open an issue first and wait for the maintainer to agree. This includes new features, new dependencies, and any change to what gets signed or to [DESIGN.md](DESIGN.md).

Report security problems [privately](SECURITY.md), not in an issue.

## What helps now

1. **Evidence from ZIMRA's test environment.** A receipt or fiscal day it accepted, with the exact fields that were signed. [`vectors/README.md`](vectors/README.md) says what to include and what to remove.
2. **Answers to the open questions** in section 13 of the design. [What Tela has seen FDMS do](docs/fdms-behaviour.md) says how each could be settled. The most useful are how big a rounding difference FDMS allows, and whether it accepts a price × quantity that needs rounding.
3. **Mistakes in the signing rules**, with the section of ZIMRA's spec that shows the problem.
4. **Tests and clearer docs** for what is already built.

The engine and the HTTP API are built. The engine has run three whole days on ZIMRA's test system. The API has only been tested against a fake FDMS. Databases other than SQLite are planned but not started. Open an issue if you want to work on one. Work follows the milestones in section 12 of the design.

## Pull requests

- Read [DESIGN.md](DESIGN.md) and [AGENTS.md](AGENTS.md) first.
- Make one change per pull request, and link the issue if there is one.
- Explain why the change is correct, with the section of ZIMRA's spec it relies on.

## Only share what you have the right to

Use only ZIMRA's public documents, your own test-environment results, and openly licensed code within its licence. Do not submit code, keys, documents or data that belong to an employer or client.

Contributions are accepted under the [Apache-2.0](LICENSE) licence.
