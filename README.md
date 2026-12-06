# OPTN Hedge (OPTN Labs)

Non-custodial peer-to-peer **AnyHedge v0.12** website, contract simulator, P2P orderbook, and self-hosted settlement watcher for **Bitcoin Cash (BCH)** — built clean-room under MIT license to preserve AnyHedge trading for the community as BCH Bull retires new contract creation on December 14, 2026.

## Highlights

- **Pure P2P Counterparty Model (Zero LP Liability):** Peers post and match Hedge (1x Short), Leveraged Long, and Leveraged Short offers directly against each other. OPTN Labs takes **zero counterparty balance-sheet risk**.
- **Real AnyHedge v0.12 Compilation:** Backend compiles mainnet P2SH32 contracts directly from the fully vendored sources in [`vendor/`](./vendor) (`@generalprotocols/anyhedge@2.1.0`, `@generalprotocols/anyhedge-contracts@0.12.1`, `@generalprotocols/price-oracle@4.0.0`) and verifies Schnorr-signed price feeds. No General Protocols GitHub or npm package is fetched at install, build, or runtime.
- **GP Settlement Service Fee:** Each contract pays the exact fee returned by General Protocols' `AnyHedgeManager.estimateServiceFee()` (the same duration- and risk-priced schedule BCH Bull used), attached on-chain via `anyHedgeManager.addContractFee()` and honoring AnyHedge's `1,332 sat` dust limit. Only the destination address is OPTN's:
  - Recipient addresses are supplied via environment variables (`OPTN_HEDGE_FEE_RECIPIENT_*`) or `packages/shared/src/optnFeeConfig.ts`; they are intentionally not published in this README.
- **Self-Hosted Website, API & Settlement Watcher:** Serves the React/Vite frontend, live WebSocket P2P orderbook, 9-oracle feed cache, and automated liquidation/maturation checker on your own server.
- **Archived Protocol Docs & Snapshots:** Includes the official [AnyHedge Whitepaper PDF](./docs/archive/AnyHedge_Whitepaper.pdf), [AnyHedge Numerical Analysis Audit PDF](./docs/archive/AnyHedge_Numerical_Analysis_Audit.pdf), and live oracle/premium snapshots under `docs/archive/live-snapshots/`.

## Repository Structure

```text
optn-hedge/
├── packages/shared/          # Shared TypeScript math, 9-oracle catalog, fee splitter
├── apps/server/              # Express 5 + WebSocket P2P orderbook, AnyHedge v0.12 compiler, settlement watcher
├── apps/web/                 # Clean-room React/Vite website + interactive Hedge/Long/Short dApp
├── docs/archive/             # Whitepaper PDF, Numerical Analysis Audit PDF, live oracle/premium JSON snapshots
├── REVENUE_AND_ARCHITECTURE.md
├── MANIFEST.md
├── Dockerfile.server
├── Dockerfile.web
├── nginx.conf
└── docker-compose.yml
```

## Quick Start (Local Development)

```bash
npm install --ignore-scripts
npm run check:github   # fails if any General Protocols dep tries to leave vendor/
npm run build
npm test
npm run typecheck
```

`prebuild`/`pretest` run the same check automatically: the repo fetches nothing from GitHub, and all General Protocols code resolves to the committed copies in `vendor/`.

Start backend & frontend in separate terminals:

```bash
npm run dev:server   # API + WebSocket + Settlement Watcher on :8080
npm run dev:web      # Vite UI on :5173 (proxies /api, /ws, /docs/archive to :8080)
```

## One-Command Server Deployment (Docker Compose)

```bash
cp .env.example .env
# Edit .env when SayoshiNakamario's BCH address is ready
docker compose up -d --build
```

For single-process Node hosting without Nginx, build all workspaces and set `SERVE_WEB_DIST=true`:

```bash
npm run build
SERVE_WEB_DIST=true npm start
```
