# OPTN Hedge (OPTN Labs)

Non-custodial, peer-to-peer derivatives for **Bitcoin Cash**. Open hedged positions, leveraged longs, and leveraged shorts directly against other traders — with a self-hosted web app, interactive contract simulator, live P2P orderbook, self-hosted price oracle service, and automated on-chain settlement watcher.

## Highlights

- **Pure P2P Counterparty Model (Zero LP Liability):** Peers post and match Hedge (1x Short), Leveraged Long, and Leveraged Short offers directly against each other. OPTN Labs takes **zero counterparty balance-sheet risk**.
- **100% Self-Contained Repository:** All AnyHedge v0.12 contracts, SDKs, PriceOracle libraries, whitepaper, and audit PDFs are vendored inside `vendor/` and `docs/archive/` so OPTN Hedge builds and runs with zero dependency on external repositories.
- **100% Local Settlement Fee Schedule:** Duration-based settlement fees (`~0.04%` at 2h up to `~1.11%` at 180d, configurable via `.env`) are computed locally with zero external fee-estimation API calls and split across configured payout recipients on-chain.
- **Primary → Fallback Price Oracle Redundancy:** Includes a self-hosted Price Oracle service (`apps/oracle`) supporting both persistent relay mirroring and independent Schnorr price signing. `apps/server` automatically tries `PRIMARY_ORACLE_RELAY_URL` first, fails over to `FALLBACK_ORACLE_RELAY_URL` if primary is unset or unreachable, and recovers automatically when primary returns.
- **On-Chain Funding Checks and Automatic Settlement:** The settlement watcher finds each contract's funding transaction through Fulcrum/Electrum, checks the exact contract amount and every fee output, then scans signed oracle prices in order and broadcasts the liquidation or maturity payout itself. Contracts closed some other way (for example by both traders agreeing to an early close) are detected and marked settled.
- **Settle Without OPTN:** `npm --workspace @optn-hedge/server run settle -- /abs/path/contract.json --broadcast` settles a contract from its saved file ("Save contract file" on the Contracts page, or `GET /api/v1/contracts/:address`) using any Electrum server and oracle relay, so traders never depend on OPTN's server to get paid.
- **Rust Matching Engine (`crates/optn-match`):** Deterministic batch auction for premium series, cleared once per oracle price update. Anyone can re-run a published batch and get the same fills and hashes.
- **Reference Market Maker (`crates/optn-mm`):** A Rust bot that quotes both sides of each series around a mid premium and funds its own fills automatically, so the book is never empty.
- **On-Chain Offers:** Lock coins once with the terms you accept, then walk away. Anyone can fill the offer into a contract with exactly those terms, in full or in part, and nobody needs your signature again. Cancel at any time; an expired offer is sent back to you. See [docs/onchain-offers.md](docs/onchain-offers.md).
- **Independent Start-Price Check:** New contracts stop when the settlement oracle's BCH/USD price is more than 2% away from Chainlink's. Contracts that are already open settle on their own oracle only.
- **Signed Orders with Proof of Funds:** Orders are signed by the trader's key and must point at unspent coins locked to that key that cover the order. Each fill becomes its own contract, started at the oracle price published after the batch closed.
- **Wallet Connection with WizardConnect:** Pair Paytaca, Selene or any WizardConnect wallet by QR code or `wiz://` link (Nostr relay, no account or API key). The wallet shares its public keys; it signs each order and funding transaction, and keys never leave it.
- **One-Transaction Funding:** Both traders' coins fund a contract in a single transaction. The server builds it, each wallet signs only its own inputs (WalletConnect `bch_signTransaction`), and nothing is broadcast unless both signatures check out and the price stayed within `FUNDING_MAX_PRICE_MOVE_BPS`. A side that misses its deadline loses the match; the other side's order goes back on the book.

## Repository Structure

```text
optn-hedge/
├── packages/shared/          # Shared TypeScript contract math, 9-oracle catalog, local fee schedule & splitter
├── apps/server/              # Express 5 + WebSocket P2P orderbook, AnyHedge v0.12 compiler, settlement watcher
├── apps/oracle/              # Self-hosted OPTN Price Oracle (relay mirror + independent Schnorr signer)
├── apps/web/                 # React/Vite website + interactive Hedge/Long/Short dApp
├── contracts/                # On-chain offer covenant (CashScript) and its pinned compiler
├── crates/optn-match/        # Rust matching engine (library + `optn-match` CLI) with JSON test vectors
├── crates/optn-mm/           # Reference market maker bot (Rust)
├── deploy/chipnet-demo/      # Public chipnet deployment
├── vendor/                   # Vendored AnyHedge v0.12 contracts, SDKs, PriceOracle library, client & specs
├── docs/onchain-offers.md    # On-chain offer format, rules and API for wallets, bots and matchers
├── docs/archive/             # AnyHedge Whitepaper PDF, Numerical Analysis Audit PDF, archived snapshots
├── MATCHING_ENGINE_PLAN.md   # Matching engine, no-LP liquidity model, oracle strategy, prior art
├── PRODUCTION_ROADMAP.md     # Mainnet production roadmap (Rust-first architecture)
├── Dockerfile.server
├── Dockerfile.oracle
├── Dockerfile.web
├── nginx.conf
└── docker-compose.yml
```

## Quick Start (Local Development)

```bash
npm install --ignore-scripts
npm run check:vendor   # verifies all vendored dependencies resolve locally
npm run build
npm test
npm run typecheck
cargo test --locked     # Rust matching engine and market maker
```

`prebuild` and `pretest` run `check:vendor` automatically so nothing drifts to external Git URLs.

Start services in separate terminals:

```bash
npm run dev:server   # API + WebSocket + Settlement Watcher on :8080
npm run dev:web      # Vite UI on :5173 (proxies /api, /ws, /docs/archive to :8080)
npm run dev:oracle   # Optional self-hosted Price Oracle on :7080
```

## Trading API (batch auction)

A batch clears at the first oracle price after its orders at which orders cross. A price at which nothing crosses leaves no batch record; the orders wait for the next one. After an outage the auction goes on at the current price: it never clears at one more than 5 minutes old.

On-chain offers have their own routes under `/api/v1/onchain-offers`, listed in [docs/onchain-offers.md](docs/onchain-offers.md).

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/api/v1/series` | Series list with aggregated book levels and last clearing premium |
| GET | `/api/v1/orders?seriesId=&status=&limit=` | Public order book: full signed orders (default `status=open`, time priority, up to 2000) |
| POST | `/api/v1/orders` | Submit a signed order (`SubmitOrderRequest`) |
| GET / DELETE | `/api/v1/orders/:id` | Order status / signed cancel (`{ "signature" }`) |
| GET | `/api/v1/batches?seriesId=&limit=` | Batch transcripts (input, result, hashes) for independent re-runs |
| POST | `/api/v1/contracts/:address/funding/inputs` | A side commits its coins and change address (signed) |
| POST | `/api/v1/contracts/:address/funding/signature` | A side returns its wallet-signed funding tx |
| POST | `/api/v1/contracts/:address/settle` | Broadcast a ready settlement |
| GET | `/api/v1/contracts/:address/mutual-close/preview` | Terms and unsigned tx for an early close (`kind=early_maturation` or `refund`, optional `settlementPrice`) |
| POST | `/api/v1/contracts/:address/mutual-close` | Propose an early close (with `kind`) or sign the open one; broadcasts once both sides signed |

Signing digests (`orderSigningDigest`, `cancelSigningDigest`, `fundingInputsSigningDigest`) are in `packages/shared/src/series.ts` and match `crates/optn-match`. A signature can be:

- hex Schnorr or DER over the digest (bots and SDKs);
- a base64 signed message of the digest's hex (`bch_signMessage`);
- `proof:<tx hex>` for wallets that only sign transactions (WizardConnect): a transaction spending the order's coins (the first on the trader key) to an `OP_RETURN` of `OPTN-HEDGE-PROOF` + digest, change back to the trader key, locktime 2100-01-01 and non-final sequences, so it can never be mined. See `packages/shared/src/proof.ts`; the server checks every input in the BCH VM and requires `SIGHASH_ALL`. A proof may spend coins on several keys of one wallet.

Supporting endpoints: `GET /api/v1/series/:id/required-funds` and `POST /api/v1/chain/utxos` (unspent plain-BCH coins for up to 60 addresses).

### Open order book: build your own frontend, bot or checker

The order book is public and the API allows any origin (CORS), so any wallet, dashboard or bot can use it without asking:

- **Read** every open order with its signature and funding coins from `GET /api/v1/orders`, the book levels from `GET /api/v1/series`, and live updates from the `/ws` WebSocket.
- **Post** orders signed by the trader's own key with `POST /api/v1/orders`; the signing digests are in `packages/shared/src/series.ts`.
- **Check** every match: `GET /api/v1/batches` returns each batch's exact input and result, and running the input through `crates/optn-match` must give the same fills and hashes.
- **Settle** without this server: the `settle` command above pays out any contract from its JSON.

- **Match** on-chain offers yourself: they carry their terms on chain, so any indexer can list them and anyone can fill them. The format, the transaction layout and the API are in [docs/onchain-offers.md](docs/onchain-offers.md).

There are two ways to trade. Batch auction orders cost nothing to place, and both traders sign the funding transaction after a match. On-chain offers lock the coins first and need no further signature. The offer covenant has not had an outside audit yet, so keep sizes small (`MAX_ORDER_LOTS`).

## Server Deployment (Docker Compose)

### 1. Standard deployment (uses fallback oracle relay until OPTN hosts its own)

```bash
cp .env.example .env
# Set OPTN_HEDGE_FEE_RECIPIENT_* payout addresses in .env
docker compose up -d --build
```

To try it on chipnet (test coins) on your own computer, install Docker and run this one line (macOS or Linux). It downloads, builds, starts and opens the site at http://localhost:8088:

```bash
git clone https://github.com/CyberAshven/optn-hedge.git && cd optn-hedge && BCH_NETWORK=chipnet ELECTRUM_SERVERS= WEB_PORT=8088 docker compose up -d --build && until curl -sf http://localhost:8088/api/v1/health >/dev/null; do sleep 2; done && (open http://localhost:8088 || xdg-open http://localhost:8088)
```

Windows (PowerShell):

```powershell
git clone https://github.com/CyberAshven/optn-hedge.git; cd optn-hedge; $env:BCH_NETWORK="chipnet"; $env:ELECTRUM_SERVERS=" "; $env:WEB_PORT="8088"; docker compose up -d --build; Start-Process http://localhost:8088
```

Stop it with `docker compose down` in the `optn-hedge` folder.

A public chipnet test deployment (server, web app and the reference market maker, each in a locked-down container) is described in [deploy/chipnet-demo](deploy/chipnet-demo/README.md).

### 2. Full self-hosted deployment with OPTN Price Oracle + automatic fallback

Set `PRIMARY_ORACLE_RELAY_URL=http://oracle:7080` in `.env` (and optionally `OPTN_ORACLE_PRIVATE_KEY_WIF` to sign OPTN's own BCH/USD feed), then run:

```bash
docker compose --profile oracle up -d --build
```

If `oracle` ever goes down, `server` automatically fails over to `FALLBACK_ORACLE_RELAY_URL` and automatically switches back once `oracle` recovers.

### 3. Public HTTPS

Point a domain's DNS at the server and open ports 80 and 443. In `.env` set `DOMAIN=your.domain`, `WEB_BIND=127.0.0.1` and `WEB_PORT=8081`, then:

```bash
docker compose --profile https up -d --build
```

Caddy (`Caddyfile`) obtains and renews the certificate itself, redirects HTTP to HTTPS, and adds HSTS and the usual security headers.

### 4. Check before you open

`npm --workspace @optn-hedge/server run preflight` (with Docker: `docker compose run --rm server node apps/server/dist/cli/preflight.js`) reads the same settings as the server and reports what is wrong or missing: payout addresses and their network, every Electrum server's height, the oracle's price age and end date for each contract length, the Chainlink check, the matching engine, backups and the order size cap. It changes nothing and exits with an error while a check fails.

For a first mainnet run set `MAX_ORDER_LOTS` (1 lot is 10 USD) and raise it after an audit of the offer covenant.

### Start-price check

`CHAINLINK_BSC_RPC_URLS` lists the BNB Chain endpoints used to read Chainlink's BCH/USD price (`off` disables the check) and `PRICE_GUARD_MAX_DEVIATION_BPS` sets the largest accepted difference (default 200). While the prices disagree, the server opens no new contracts. When Chainlink cannot be read, trading continues and `/api/v1/health` shows the check as unverified.

### Abuse limits

Each client IP gets a token bucket per class of request: reads 600/min, writes 60/min, and 30/min for the endpoints that query the chain or run simulations (`/api/v1/chain/utxos`, `/api/v1/simulate`). Over the limit the API answers `429` with `Retry-After`. WebSocket connections are capped at 20 per IP. All limits are set in `.env` (`RATE_LIMIT_*`, `WS_MAX_PER_IP`; `0` turns one off), and `RATE_LIMIT_EXEMPT_IPS` lifts them for trusted bots such as a market maker running next to the server. The client IP comes from `X-Forwarded-For` only through proxies matched by `TRUST_PROXY` (default: loopback and private networks, which covers the bundled nginx and Caddy).

### Data and backups

The server keeps all state in one SQLite database, `DATA_DIR/optn-hedge.db`, using Node's built-in `node:sqlite` (Node 22.16 or later; no extra package). Every change is written in a transaction with `synchronous=FULL` before the API answers, and a cleared batch is stored together with its orders, contracts and series state or not at all. On first start, a `optn-hedge-state.json` from an older version is imported once and renamed to `optn-hedge-state.json.imported`.

A consistent online copy is written to `BACKUP_DIR` (default `DATA_DIR/backups`) at start-up and every `BACKUP_INTERVAL_MS` (default 6 hours); the newest `BACKUP_KEEP` copies (default 28) are kept. To restore, stop the server and copy a backup over `optn-hedge.db`. Copy the backup directory to another machine as well.

### Single-process Node hosting (without Nginx)

```bash
npm run build
SERVE_WEB_DIST=true npm start
```
