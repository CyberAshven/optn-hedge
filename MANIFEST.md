# OPTN Hedge — Local Archive Manifest

- **Captured At (UTC):** `2026-12-06T16:09:00Z` (`2026-12-06 19:09+03:00`)
- **Workspace Root:** `/home/cyberpunk/work/optn-hedge`
- **Security Policy:** Every upstream repository was bare-cloned into `/tmp/optn-scan/`, scanned offline with `supply-chain-guard` (`scan.sh`) **before** checkout, and zero package installs (`npm install`/`ci`) or repo scripts were executed.
- **Copyright Policy:** Proprietary website assets from `www.bchbull.com`, `app.bchbull.com`, and `anyhedge.com` HTML/JS/CSS/branding were **not** scraped; only MIT/open-source repositories, public PDF documentation, and live JSON protocol endpoints were archived.

---

## 1. Vendored Upstream Open-Source Repositories (`vendor/`)

All seven repos below are vendored in-repo under `vendor/<name>/` (see [vendor/README.md](./vendor/README.md)) and are also mirrored locally at `/home/cyberpunk/work/optn-hedge-upstream-repos/`.

| Local Folder | Upstream URL | Branch | Checked-Out Commit SHA | Commit Date | License | `supply-chain-guard` Result |
|---|---|---|---|---|---|---|
| `anyhedge-contracts` | `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge-contracts` | `development` | `9505f738486becfc297d42d91c4fc4685bec7a14` | `2025-10-11 09:50:34 +0000` | MIT (`LICENSE`, `package.json`: v0.12.1) | Exit `0` — 0 hits, 0 review items (`HEAD`, `--since 180`) |
| `anyhedge-library` | `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge-library` | `development` | `bf87e6769abe8030b217fa00b4c346695dbd8055` | `2025-10-21 07:03:01 +0000` | MIT (`LICENSE`, `package.json`: v2.1.0) | Exit `0` — 0 hits, 0 review items (`HEAD`, `--since 180`) |
| `anyhedge-whitepaper` | `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge-whitepaper` | `master` | `f7f800551b204fe40c9f572dcf55e84b05a7e2c9` | `2020-03-30 12:16:27 +0900` | No `LICENSE` file in repo (public reference) | Exit `0` — 0 hits, 0 review items (`HEAD`, `--since 180`) |
| `priceoracle-library` | `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/priceoracle-library` | `development` | `048b4deb76f99e816e98b57eeb618f69e40c526e` | `2025-10-28 07:20:50 +0000` | MIT (`LICENSE`, `package.json`: v4.0.0) | Exit `0` — 0 hits, 0 review items (`HEAD`, `--since 180`) |
| `priceoracle-specification` | `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/priceoracle-specification` | `master` | `49f3d9fbb988a05592851bfeb114ceae33430edc` | `2023-09-07 06:17:57 +0000` | No `LICENSE` file in repo (public reference) | Exit `0` — 0 hits, 0 review items (`HEAD`, `--since 180`) |
| `priceoracle-client` | `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/priceoracle-client` | `development` | `f765afc866c196346aa9d7cce92c04caaed04d13` | `2025-11-03 05:13:26 +0000` | MIT (`LICENCE`, `package.json`: v0.0.1) | Exit `0` — 0 hits, 0 review items (`HEAD`, `--since 180`) |
| `hedgycash-reference` | `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/hedgycash-reference` | `master` | `bf2fe0781b34d6ec693ad8e6aff964eded8fa360` | `2020-09-06 20:59:05 -0300` | MIT (`LICENSE`; `package.json` lists `ISC`) | Exit `0` — 0 hits, 0 review items (`HEAD`, `--since 180`, `--github BCHDEVCON3/hedgycash`) |

### Skipped Upstream Repository
- `https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge/ci-testing` — Empty/disabled repository (`default_branch: null`, `repository_access` unavailable, HTTP `403` on tree API).

---

## 2. Archived PDFs & Live Protocol Snapshots (`docs/archive/`)

| Relative Path | Source URL | Size (Bytes) | SHA-256 |
|---|---|---:|---|
| `docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf` | `https://anyhedge.com/downloads/AnyHedge%20Numerical%20Analysis.pdf` | `948140` | `2df450661c1f24cf521b510b26b5e8e78c3b6da130bda7458d9b86e07e98f7bb` |
| `docs/archive/AnyHedge_Whitepaper.pdf` | `https://anyhedge.com/downloads/AnyHedge%20Whitepaper.pdf` | `292602` | `0e118c1efd93db99d6bd6b9048a03ece5758183f5c1c33da3012ebca9a5bb838` |
| `docs/archive/live-snapshots/liquidityServiceInformation.json` | `https://liquidity.anyhedge.com:443/api/v2/liquidityServiceInformation` | `4766` | `7efb467f3141002cfacb0c6b812c46b437d7b41b4562276f4ba4172dc8017766` |
| `docs/archive/live-snapshots/currentPremiumsV2.json` | `https://premiums.anyhedge.com/api/v2/currentPremiumsV2` | `1068995` | `168e5cfdd523a363d7ca4931eb2a57eda0e728645412739bef89b4c05483a271` |
| `docs/archive/live-snapshots/oracleMetadata.json` | `https://oracles.generalprotocols.com/api/v1/oracleMetadata` (queried for all 9 oracle pubkeys + decoded via PriceOracle spec) | `165269` | `27ca1163bcb4232c7c75bfd96d272492ec188c67d87c247f9657159aa7859dab` |

---

## 3. Notes on `anyhedge.com/media/`
Inspection of `https://anyhedge.com/media/` confirmed it only hosts AnyHedge's own SVG logo, color palette (`#26DE81`, `#20B265`, `#187F47`, `#1F2633`), typography (`Open Sans`, `Titillium Web`), and footer links to the **Whitepaper** and **Third Party Audit (`AnyHedge Numerical Analysis.pdf`)** preserved above.

## 4. Analysis & Architecture Guide
- See [REVENUE_AND_ARCHITECTURE.md](./REVENUE_AND_ARCHITECTURE.md) for the complete BCH Bull revenue breakdown, OPTN dev fee integration (`addContractFee()`), oracle/API inventory, and clean-room launch options for **OPTN Hedge**.
