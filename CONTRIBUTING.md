# Contributing

Open an issue before a larger change. Then send a pull request with tests, and run the checks first:

```bash
cargo fmt --all --check && cargo clippy --locked --workspace --all-targets -- -D warnings && cargo test --locked --workspace
npm run typecheck && npm test
```

## Licence of what you send

This repository is under the [AGPL-3.0-or-later](LICENSE) with the terms in [NOTICE](NOTICE). OPTN Labs also uses the core in its own website, whose source is not open. So that this stays possible, sending a pull request means:

- You wrote the change yourself, or you have the right to pass it on under these terms.
- It goes into this repository under the same licence, with the same terms.
- You give OPTN Labs a permanent, irrevocable, worldwide and free right to use, change, publish and pass on your change under any other licence too, closed ones included.
- You keep the copyright to what you wrote.

Say so in the pull request when a part comes from somewhere else, with its licence.
