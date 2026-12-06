# Vendored Upstream Source

This directory contains the complete upstream source for the open-source General Protocols stack that OPTN Hedge builds on. It is vendored into this repository so the code is owned, auditable, and reproducible here instead of being fetched from npm or any remote host at build time.

Each subdirectory is a snapshot of the upstream repository's tracked files at the commit below. Build artifacts for the packages consumed by the app (`anyhedge-library/build`, `priceoracle-library/dist`) are committed so a clean install does not need to compile them.

| Directory | Upstream | Commit | License |
|---|---|---|---|
| `anyhedge-contracts` | https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge-contracts | `9505f738486becfc297d42d91c4fc4685bec7a14` | MIT |
| `anyhedge-library` | https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge-library | `bf87e6769abe8030b217fa00b4c346695dbd8055` | MIT |
| `anyhedge-whitepaper` | https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge-whitepaper | `f7f800551b204fe40c9f572dcf55e84b05a7e2c9` | See upstream |
| `priceoracle-library` | https://github.com/CyberAshven/optn-hedge/tree/main/vendor/priceoracle-library | `048b4deb76f99e816e98b57eeb618f69e40c526e` | MIT |
| `priceoracle-client` | https://github.com/CyberAshven/optn-hedge/tree/main/vendor/priceoracle-client | `f765afc866c196346aa9d7cce92c04caaed04d13` | MIT |
| `priceoracle-specification` | https://github.com/CyberAshven/optn-hedge/tree/main/vendor/priceoracle-specification | `49f3d9fbb988a05592851bfeb114ceae33430edc` | See upstream |
| `hedgycash-reference` | https://github.com/CyberAshven/optn-hedge/tree/main/vendor/hedgycash-reference | `bf2fe0781b34d6ec693ad8e6aff964eded8fa360` | MIT |

## How the app consumes it

`apps/server` depends on the local copies, not the registry:

- `@generalprotocols/anyhedge` → `vendor/anyhedge-library`
- `@generalprotocols/anyhedge-contracts` → `vendor/anyhedge-contracts`
- `@generalprotocols/price-oracle` → `vendor/priceoracle-library`

The vendored `package.json` files have their `devDependencies` removed (lint/test/docs tooling only). npm installs the devDependencies of `file:`-linked packages, so leaving them in caused `package-lock.json` to pull `@generalprotocols/eslint-config` and `@generalprotocols/cspell-dictionary` from upstream. With them removed, a clean install resolves only the committed local copies for every General Protocols package. Nested upstream lockfiles (`vendor/**/package-lock.json`) are also removed, and `npm run check:vendor` (run by `prebuild`/`pretest`) fails the build if a forbidden remote URL, a `git+` dependency, or a nested lockfile reappears.

## Security

All seven repositories were scanned with `supply-chain-guard` at the pinned commits above before being vendored; all scans returned 0 hits and 0 review items. No upstream install or build scripts are run automatically (installs use `--ignore-scripts`).
