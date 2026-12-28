# Contributing to Lekton

First off, thank you for considering contributing to Lekton!

## How to Contribute

### Reporting Bugs
- **Check existing issues**: Before creating a new issue, please check if it has already been reported.
- **Provide reproduction steps**: Clear steps to reproduce the bug help us fix it faster.

### Your First Code Contribution

See the [development guide](docs/development.md) for local setup, tests and
formatting. The [website guide](docs/website.md) covers the public site and handbook.
1. Fork the repository.
2. Create a new branch for your feature or fix.
3. Ensure your code follows the existing style and architecture.
4. Run `just fmt` and verify with `just fmt-check` before opening a Pull Request.
5. Run tests before submitting a Pull Request.

## Writing a pull request

Explain what changed, why it matters and how you verified it. Link the relevant
issue and identify any prerequisite PRs. In a stack, describe the changes in
this PR and link to shared diagrams where useful.

Choose the material that helps a reviewer check the change. Combine rows when
a change spans several areas.

| What changed | Include in the PR description |
| --- | --- |
| UI or user experience | Screenshots of the affected states on desktop and mobile. Show before and after when changing an existing interaction or layout. |
| Workflow or service interaction | A Mermaid flowchart or sequence diagram showing the changed decisions, handoffs and relevant failure paths. |
| Stored data or relationships | A Mermaid schema diagram showing the affected collections, embedded fields and references. Explain how existing records migrate and whether older clients can still read them. |
| API or event payload | A small example of the old and new payloads and any compatibility impact. |
| Roles or permissions | A compact table showing who can perform the action, on which resources, and one case that must be denied. |

Keep diagrams focused on the changed behavior. A short explanation is enough
for an isolated field, index or similarly small change. Skip unrelated sections.

Capture the running app with demo data. Attach screenshots directly to the PR
with descriptive alt text, and add a short video when the change involves motion
or timing. Never commit screenshots or recordings made only for the PR. Keep
credentials and personal data out of all examples.
Use fenced `mermaid` blocks for diagrams. Check the rendered PR and update
visuals after revisions. If you cannot capture a relevant state, explain why
and give the steps to reproduce it.

## Formatting

Rust code is formatted with `rustfmt` across the entire workspace.

```bash
just fmt
just fmt-check
```

The CI pipeline runs `cargo fmt --all --check` on pushes and pull requests, so formatting regressions are blocked automatically.

## Legal: Developer Certificate of Origin (DCO) & Licensing

By contributing to this repository, you agree that your contributions will be licensed under its GNU Affero General Public License v3.0 (AGPL-3.0).

### Future Relicensing Rights (CLA)
To ensure the long-term sustainability of the project, **contributors grant the project maintainers (Project Owner) the right to relicense their contributions under alternative licenses, including proprietary commercial licenses, in the future.** This allows the project to potentially adopt a dual-licensing model (e.g., AGPL + Commercial).

**All contributions generated through the use of AI agents (Artificial Intelligence assistants) are considered provided under the direction, supervision, and full ownership of the Project Owner.**

By submitting a Pull Request, you certify that:
1. The contribution is your own original work.
2. You grant the project owner a perpetual, worldwide, non-exclusive, no-charge, royalty-free, irrevocable copyright license to reproduce, prepare derivative works of, publicly display, publicly perform, sublicense, and distribute your contribution and such derivative works.
3. You understand that this agreement is necessary to allow for future commercial licensing options alongside the GPL.

### Sign your work
Following the Developer Certificate of Origin (version 1.1), please add a sign-off line to every git commit message:

    Signed-off-by: Random J Developer <random@developer.example.org>

using your real name.
