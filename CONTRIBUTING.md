# Contributing to devop-loss

Thanks for your interest in improving devop-loss.

## Development workflow

1. Open an issue or discussion for significant changes before writing code.
2. Fork the repository and create a topic branch.
3. Read `docs/architecture/overview.md` and relevant ADRs before modifying architecture.
4. Keep changes focused. Prefer small complete vertical slices over broad unfinished scaffolding.
5. Add or update tests with every meaningful feature or bug fix.
6. Run formatting, linting and tests locally:

   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets --all-features -- -D warnings
   cargo test --workspace --all-targets
   cargo build --release --locked
   ```

7. Update documentation (`README.md`, `docs/`, `CHANGELOG.md`) when behavior, configuration, CLI output or architecture changes.
8. Open a pull request describing what changed and how it was verified.

## Coding standards

- Idiomatic Rust; typed errors (`thiserror`) and `Result`; no silent failure discarding.
- Keep `unsafe` out unless strictly necessary, documented and reviewed.
- Do not block the async runtime with blocking system calls; use `spawn_blocking`.
- Keep UI separate from collection, storage and business logic.
- Keep integrations optional and fault-isolated.
- Bound buffers and resource usage.
- Never log or print secrets; use the redaction helpers.
- Do not add empty placeholder modules and claim they are implemented.

## Commit and PR guidelines

- Write clear commit messages that explain why a change is needed.
- Keep pull requests reviewable; include tests and docs.
- Do not commit secrets, tokens, private keys or generated artifacts.
- Do not publish packages, create releases or change repository secrets/settings without explicit owner authorization.

## Reporting bugs

Include the devop-loss version (`devop-loss version`), OS and architecture, configuration (with secrets removed), the command run, and the output or error. For TUI issues include terminal name and size.

## Code of conduct

All participants must follow [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

## License

By contributing, you agree that your contributions are licensed under the MIT License (see [LICENSE](LICENSE)).
