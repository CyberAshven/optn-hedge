# OPTN Hedge (OPTN Labs)

Non-custodial, peer-to-peer derivatives for **Bitcoin Cash**. Open hedged positions, leveraged longs, and leveraged shorts directly against other traders — with a self-hosted web app, interactive contract simulator, live P2P orderbook, self-hosted price oracle service, and automated on-chain settlement watcher.

## Two contracts: with an oracle, and without one

| | 1. Hedge contract | 2. Option contract |
| --- | --- | --- |
| Uses an oracle | **Yes.** An outside oracle signs the price that decides the payout | **No.** The two sides swap coins at a price fixed on the first day |
| Liquidation | Yes, when the price crosses a limit | None |
| At the end | The signed price pays both sides | The holder swaps, or a bot does it for them and pays them. The bot looks at a market price, the contract does not |
| The most you can lose | Everything you locked | Holder: the premium. Writer: what the swap costs compared with the market |
| Status | **Works on chipnet** | **Works on chipnet**, with a free test dollar. No outside audit yet |

[docs/contracts.md](docs/contracts.md) compares them in full, says what can go wrong with each, and how to try them on chipnet. The order book only brings traders together: it never decides a payout and never starts a liquidation.

## Highlights

- **Pure P2P Counterparty Model (Zero LP Liability):** Peers post and match Hedge (1x Short), Leveraged Long, and Leveraged Short offers directly against each other. OPTN Labs takes **zero counterparty balance-sheet risk**.
- **100% Self-Contained Repository:** All AnyHedge v0.12 contracts, SDKs, PriceOracle libraries, whitepaper, and audit PDFs are vendored inside `vendor/` and `docs/archive/` so OPTN Hedge builds and runs with zero dependency on external repositories.
- **100% Local Settlement Fee Schedule:** Duration-based settlement fees (`~0.04%` at 2h up to `~1.11%` at 180d, configurable via `.env`) are computed locally with zero external fee-estimation API calls and split across configured payout recipients on-chain.
- **Several Oracle Relays:** Hedge contracts settle on prices signed by an outside oracle that OPTN does not run. The server reads them from `PRIMARY_ORACLE_RELAY_URL`, then `BACKUP_ORACLE_RELAY_URL`, then `FALLBACK_ORACLE_RELAY_URL`, checks every signature, and goes back to the first one when it answers again. More relays help when a relay is down. They do not help against a wrong price, because they all pass on the messages of the same oracle. `optn-server oracle` is a relay of your own.
- **On-Chain Funding Checks and Automatic Settlement:** The settlement watcher finds each contract's funding transaction through Fulcrum/Electrum, checks the exact contract amount and every fee output, then scans signed oracle prices in order and broadcasts the liquidation or maturity payout itself. Contracts closed some other way (for example by both traders agreeing to an early close) are detected and marked settled.
- **Several Chain Servers:** The server reads the chain from Fulcrum servers, your own ones first (`OWN_ELECTRUM_SERVERS`), then public ones of different operators (`ELECTRUM_SERVERS`). One that is lost, two blocks behind the others or on another network is left out until it is well again, and a transaction goes to three of them at once. When none of them takes a payout, nodes of the Bitcoin Cash network get it directly (`OWN_NODES`, `PUBLIC_NODES`).
- **Settle Without OPTN:** `optn-server settle contract.json --broadcast` pays out a contract from its saved file ("Save contract file" on the Contracts page, or `GET /api/v1/contracts/:address`) using any Electrum server and oracle relay, so traders never depend on OPTN's server to get paid. Build it with `cargo build --locked --release -p optn-server`.
- **Copies of Contract Terms on Nostr:** A payout needs the terms of the contract, and the chain has only their hash. With a key for it, a server on chipnet copies the terms of every contract that holds coins to several public relays, for the day when the server and its data are gone. See [docs/terms-copies.md](docs/terms-copies.md).
- **Rust Server (`crates/optn-server`):** One small binary with the API, the order books, contract funding and settlement, and an oracle relay. Everything behind the page is Rust. The contract math, scripts and signatures are in `crates/optn-core`, which gives the same bytes as the vendored AnyHedge library.
- **Rust Matching Engine (`crates/optn-match`):** Deterministic batch auction for premium series, cleared once per oracle price update. Anyone can re-run a published batch and get the same fills and hashes.
- **Reference Market Maker (`crates/optn-mm`):** A Rust bot that quotes both sides of each series around a mid premium and funds its own fills automatically, so the book is never empty. It also keeps options of both kinds on offer around the price of now, and settles those that have ended.
- **On-Chain Offers:** Lock coins once with the terms you accept, then walk away. Anyone can fill the offer into a contract with exactly those terms, in full or in part, and nobody needs your signature again. Cancel at any time; an expired offer is sent back to you. See [docs/onchain-offers.md](docs/onchain-offers.md).
- **Options Without an Oracle:** The writer locks BCH or dollar tokens, the buyer pays a premium for the right to swap at a fixed price until a fixed date. A holder who does nothing is normally paid out too: after the end anybody may swap for them, and has to give them a share that starts at everything and falls until it pays somebody to do it. Our bot does, but nobody has to, so with a lot at stake the holder should swap before the end. The contract never reads a price, so nothing can be liquidated. On chipnet only until it is audited. See [docs/options.md](docs/options.md).
- **Market Prices From Our Own Order Book:** The Market page and `GET /api/v1/market` show for every end date at which price BCH can be sold and bought right now, in both contracts, with the spread. Every price is a link to the form that trades it. The prices are only shown: no contract settles on them. See [docs/market.md](docs/market.md).
- **Independent Start-Price Check:** New contracts stop when the settlement oracle's BCH/USD price is more than 2% away from Chainlink's, or when Chainlink cannot be read. Contracts that are already open settle on their own oracle only.
- **Signed Orders with Proof of Funds:** Orders are signed by the trader's key and must point at unspent coins locked to that key that cover the order. Each fill becomes its own contract, started at the oracle price published after the batch closed.
- **Wallet Connection with WizardConnect:** Pair Paytaca, Selene or any WizardConnect wallet by QR code or `wiz://` link (Nostr relay, no account or API key). The wallet shares its public keys; it signs each order and funding transaction, and keys never leave it.
- **One-Transaction Funding:** Both traders' coins fund a contract in a single transaction. The server builds it, each wallet signs only its own inputs (WalletConnect `bch_signTransaction`), and nothing is broadcast unless both signatures check out and the price stayed within `FUNDING_MAX_PRICE_MOVE_BPS`. A side that misses its deadline loses the match; the other side's order goes back on the book.

## Repository Structure

```text
optn-hedge/
├── apps/web/                 # React/Vite website + interactive Hedge/Long/Short dApp
├── contracts/                # On-chain offer and option covenants (CashScript) and their pinned compiler
├── crates/optn-server/       # The server: API, order books, contract funding, settlement; and the oracle relay (Rust)
├── crates/optn-core/         # Contract math, scripts, transactions, signatures and checks (Rust)
├── crates/optn-wasm/         # optn-core for the website, as WebAssembly (Rust)
├── crates/optn-match/        # Matching engine (library + `optn-match` CLI) with JSON test vectors (Rust)
├── crates/optn-mm/           # Reference market maker bot (Rust)
├── deploy/chipnet-demo/      # Public chipnet deployment
├── deploy/mainnet/           # Deployment for real coins, on one computer
├── scripts/chipnet/          # Live tests of both contracts on a running chipnet site, with test wallets
├── vendor/                   # Vendored AnyHedge v0.12 contracts, SDKs, PriceOracle library, client & specs
├── docs/contracts.md         # The two contracts compared: with an oracle, and without one
├── docs/onchain-offers.md    # On-chain offer format, rules and API for wallets, bots and matchers
├── docs/options.md           # Options without an oracle: format, rules and API
├── docs/market.md            # Market prices from the order book: how they are made, and the feed
├── docs/terms-copies.md      # Copies of contract terms on Nostr: what they show, and their format
├── docs/archive/             # AnyHedge Whitepaper PDF, Numerical Analysis Audit PDF
├── PRODUCTION_ROADMAP.md     # Mainnet production roadmap (Rust-first architecture)
├── Dockerfile.server
├── Dockerfile.web
├── Dockerfile.mm
├── nginx.conf
└── docker-compose.yml
```

## Quick Start (Local Development)

```bash
rustup target add wasm32-unknown-unknown   # the website builds its core from Rust
npm install --ignore-scripts
npm run check:vendor   # verifies all vendored dependencies resolve locally
npm run build
npm test
npm run typecheck
cargo test --locked --workspace   # server, contract core, matching engine and market maker
```

`prebuild` and `pretest` run `check:vendor` automatically so nothing drifts to external Git URLs.

Start services in separate terminals:

```bash
npm run dev:server   # API + WebSocket + settlement on :8080 (cargo run -p optn-server)
npm run dev:web      # Vite UI on :5173 (proxies /api, /ws, /docs/archive to :8080)
npm run dev:oracle   # Optional: an oracle relay of your own on :7080 (cargo run -p optn-server -- oracle)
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
| GET | `/api/v1/batches?seriesId=&limit=&traded=` | Batch transcripts (input, result, hashes) for independent re-runs. `traded=true` leaves out the ones that only refused orders |
| GET | `/api/v1/contracts` | All contracts, the newest first. For one that has ended the list leaves out `fundingSession` and `mutualClose` |
| GET | `/api/v1/contracts/:address` | One contract with everything |
| POST | `/api/v1/contracts/:address/funding/inputs` | A side commits its coins and change address (signed) |
| POST | `/api/v1/contracts/:address/funding/signature` | A side returns its wallet-signed funding tx |
| POST | `/api/v1/contracts/:address/settle` | Broadcast a ready settlement |
| GET | `/api/v1/contracts/:address/mutual-close/preview` | Terms and unsigned tx for an early close (`kind=early_maturation` or `refund`, optional `settlementPrice`). Without a price it takes the oracle's newest one, or Chainlink's when the oracle is silent, and `settlementPriceFrom` says which |
| POST | `/api/v1/contracts/:address/mutual-close` | Propose an early close (with `kind`) or sign the open one; broadcasts once both sides signed |

The signing digests are `order_signing_digest` and `cancel_signing_digest` in `crates/optn-match/src/digest.rs` and `funding_inputs_signing_digest` in `crates/optn-core/src/series.rs`. A signature can be:

- hex Schnorr or DER over the digest (bots and SDKs);
- a base64 signed message of the digest's hex (`bch_signMessage`);
- `proof:<tx hex>` for wallets that only sign transactions (WizardConnect): a transaction spending the order's coins (the first on the trader key) to an `OP_RETURN` of `OPTN-HEDGE-PROOF` + digest, change back to the trader key, locktime 2100-01-01 and non-final sequences, so it can never be mined. See `crates/optn-core/src/proof.rs`; the server checks the signature of every input and requires `SIGHASH_ALL`. A proof may spend coins on several keys of one wallet.

Supporting endpoints: `GET /api/v1/series/:id/required-funds`, `POST /api/v1/chain/utxos` (unspent plain-BCH coins for up to 60 addresses, 10,000 coins at most; with `"tokens": true` also coins that carry fungible tokens; `inUse` marks those that an open order or a contract waits for) and `POST /api/v1/chain/transactions` (sends a signed transaction, `{ "signedTransactionHex" }`).

On chipnet a bot can give test coins to newcomers. The server only keeps the queue: `POST /api/v1/test-coins` with `{ "address" }` asks for some, once a day for each address, and the same request says later what came of it. `GET /api/v1/test-coins` lists who is waiting, and `POST /api/v1/test-coins/pay` sends the transaction that pays them.

### Open order book: build your own frontend, bot or checker

The order book is public and the API allows any origin (CORS), so any wallet, dashboard or bot can use it without asking:

- **Show** what BCH costs on a later day, with the spread, from `GET /api/v1/market`. The numbers are in [docs/market.md](docs/market.md).
- **Read** every open order with its signature and funding coins from `GET /api/v1/orders`, the book levels from `GET /api/v1/series`, and live updates from the `/ws` WebSocket.
- **Post** orders signed by the trader's own key with `POST /api/v1/orders`; the signing digests are in `crates/optn-match/src/digest.rs`.
- **Check** every match: `GET /api/v1/batches` returns each batch's exact input and result, and running the input through `crates/optn-match` must give the same fills and hashes.
- **Settle** without this server: the `settle` command above pays out any contract from its JSON.

- **Match** on-chain offers yourself: they carry their terms on chain, so any indexer can list them and anyone can fill them. The format, the transaction layout and the API are in [docs/onchain-offers.md](docs/onchain-offers.md). The same goes for options, in [docs/options.md](docs/options.md).

There are two ways to trade. Batch auction orders cost nothing to place, and both traders sign the funding transaction after a match. On-chain offers lock the coins first and need no further signature. The offer covenant has not had an outside audit yet, so keep sizes small (`MAX_ORDER_LOTS`).

## Server Deployment (Docker Compose)

### 1. Standard deployment

```bash
cp .env.example .env
# Set OPTN_HEDGE_FEE_RECIPIENT_* payout addresses in .env
docker compose up -d --build
```

To try it on chipnet (test coins) on your own computer, install Docker and run this one line (macOS or Linux). It downloads, builds, starts and opens the site at http://localhost:8088:

```bash
git clone https://github.com/CyberAshven/optn-hedge.git && cd optn-hedge && BCH_NETWORK=chipnet WEB_PORT=8088 docker compose up -d --build && until curl -sf http://localhost:8088/api/v1/health >/dev/null; do sleep 2; done && (open http://localhost:8088 || xdg-open http://localhost:8088)
```

Windows (PowerShell):

```powershell
git clone https://github.com/CyberAshven/optn-hedge.git; cd optn-hedge; $env:BCH_NETWORK="chipnet"; $env:WEB_PORT="8088"; docker compose up -d --build; Start-Process http://localhost:8088
```

Stop it with `docker compose down` in the `optn-hedge` folder.

A public chipnet test deployment (server, oracle relay, web app and the reference market maker, each in a locked-down container) is described in [deploy/chipnet-demo](deploy/chipnet-demo/README.md).

### 2. With an oracle relay of your own

Set `PRIMARY_ORACLE_RELAY_URL=http://oracle:7080` in `.env`, then run:

```bash
docker compose --profile oracle up -d --build
```

This runs `optn-server oracle` next to the server. Every 30 seconds it reads what the public oracles have signed, checks the signatures and keeps the newest 20,000 prices of each one, which is two weeks (`ORACLE_KEEP_PRICES`). When the relay goes down, or when its newest price is more than ten minutes old, the server reads `FALLBACK_ORACLE_RELAY_URL`, and goes back to the relay once that has new prices again.

Other programs can read it like the public relay: `/api/v1/oracleMessages?publicKey=&count=` gives the newest prices of one oracle, at most 500 at once. `minDataSequence`, `maxDataSequence`, `minMessageTimestamp` and `maxMessageTimestamp` narrow that down, and any other question gets an error. `/api/v1/oracles` has the newest price of each oracle, and `/api/v1/health` says how the relay is doing and how many prices it still lacks.

With a key (`OPTN_ORACLE_PRIVATE_KEY_WIF` and `ORACLE_ENDING_TIMESTAMP`) it is an oracle as well. Every minute it signs a BCH/USD price: the median of what the dollar books of exchanges say, what their USDT books say, and what Chainlink and the public oracle say. When too few of them answer, or when they do not agree, it signs nothing, and `/api/v1/health` says why. No contract uses that price unless a server names the key in `OPTN_ORACLE_PUBLIC_KEYS`. OPTN leaves that empty and does not sign the prices that contracts settle on.

A contract accepts any two signed prices with consecutive numbers. A key that signs two different prices under one number lets a trader choose between them, so:

- run one service for each key, never two;
- set `ORACLE_SIGNER_ALLOW_FRESH_START=true` only for the first start of a new key;
- to move the service, stop it and move its whole data folder. Never go on from an older copy: take a new key instead;
- run a second relay on another machine that reads this one: there, set `UPSTREAM_ORACLE_RELAY_URL` to this service and `ORACLE_MIRROR_PUBLIC_KEYS` to its public key. Here, set `ORACLE_SEQUENCE_CHECK_URLS` to that relay. After a start this service then signs nothing before the relay has confirmed which price was the last one, and it stops when the relay holds a price of its key that it does not have itself.

The prices of its own key are never deleted, because a contract can need them months later.

### 3. With a bot

On chipnet the site offers options too, and somebody has to pay them out at the end. Run a bot for that next to the server. Give it a wallet of its own, put the key of that wallet into a file that only you can read, set `BOT_WALLET_FILE=/abs/path/bot-wallet.json` in `.env`, then run:

```bash
docker compose --profile bot up -d --build
docker compose --profile bot logs bot   # shows the address of the bot: send it some chipnet coins
```

It settles options and does nothing else, unless you ask for more. With these two lines in `.env` it also keeps both sides of the Market page on offer. It then takes the other side of every trade with its own coins, so on mainnet it can lose real money:

```bash
MM_SERIES=USD-HEDGE-1D,USD-HEDGE-7D,USD-HEDGE-30D,USD-HEDGE-90D   # contracts with an oracle
MM_OPTION_DAYS=1,7,30                                             # options without one, on chipnet only so far
```

`MM_ONCHAIN_SERIES` and `MM_DIRECT_HOURS` fill the other two order books, and `MM_TEST_COINS_SATS` gives test coins to newcomers on chipnet. What the bot asks and pays, and what limits that, is described in [crates/optn-mm](crates/optn-mm/README.md).

### 4. Public HTTPS

Point a domain's DNS at the server and open ports 80 and 443. In `.env` set `DOMAIN=your.domain`, `WEB_BIND=127.0.0.1` and `WEB_PORT=8081`, then:

```bash
docker compose --profile https up -d --build
```

Caddy (`Caddyfile`) obtains and renews the certificate itself, redirects HTTP to HTTPS, and adds HSTS and the usual security headers.

### 5. Check before you open

`docker compose run --rm server optn-server preflight` (without Docker: `optn-server preflight`) reads the same settings as the server and reports what is wrong or missing: payout addresses and their network, every Electrum server's height, whether nodes answer, the oracle's price age and end date, the Chainlink check, the database, backups and the order size cap. It changes nothing and exits with an error while a check fails.

For a first mainnet run set `MAX_ORDER_LOTS` (1 lot is 10 USD), and raise it after an audit. On-chain offers are off on mainnet until `ONCHAIN_OFFERS=on` says otherwise, because nobody from outside has audited their contract. [deploy/mainnet](deploy/mainnet/README.md) has a deployment with these limits, in locked-down containers.

### Chain servers

`OWN_ELECTRUM_SERVERS=host:50001` puts a Fulcrum server of your own in front of the public ones, which then stand in for it. The first server in the list that is well does the work. All of them are asked for their height every 30 seconds, and a server that was left out gets its place back by itself. One that is slow, answers something that cannot be, or refuses what another one answers, is asked after the others for five minutes. What matters takes two of them, as long as two answer: a refusal counts when a second server refuses as well, and a payment into or out of a contract counts when a second server knows its transaction. A transaction goes to three servers at once and counts as sent when one of them takes it. Questions with answers of many megabytes have up to three connections to each server to themselves, because Fulcrum hangs up on whoever has too much waiting. `chainServers` in `/api/v1/health` says how many are listed, how many answer and are up to date, and the height; the log names them. With `ELECTRUM_SERVERS=none` as well, only your own servers are asked.

When no chain server takes a payout, the server gives it to nodes of the network, over the protocol that they speak with each other. Your own nodes come first (`OWN_NODES=host:8333`, on chipnet port 48333). They need no login. Then come public ones: each name in `PUBLIC_NODES` leads to many of them, and `none` leaves them out. A node has to show a block that only this chain has. Three nodes get the payout, and a fourth is only asked whether it has it. The payout is out when one of your own nodes shows it, or the fourth one, which has it from the others. The contract counts as settled when a chain server shows the payout. Until then the page says that nodes got it directly, and the server gives it out again every hour.

Only payouts of hedge contracts go this way. Funding a contract, closing it early, and the contracts on the chain need a chain server. The server looks at your own nodes and at three public ones every 30 minutes, sooner after a fault, and `nodes` in `/api/v1/health` says how many of them answer.

### Prices from Chainlink

A USD contract starts at the price that its oracle signed, if Chainlink's BCH/USD price is close to it. `CHAINLINK_BSC_RPC_URLS` lists the nodes of BNB Chain that the server reads Chainlink from. It asks all of them at once, and the newest price that two of them say counts. When no two agree, the only fresh one does. On mainnet the same price also lies on the Bitcoin Cash chain, in the token [Delphi](https://docs.riftenlabs.com/delphi/) by Riften Labs, and the server reads it through its chain servers. That one stands in while BNB Chain has no price from the last 17 minutes. It is renewed about three times an hour, so it counts for an hour. The two are one source on two ways, so they are not compared with each other.

`PRICE_GUARD_MAX_DEVIATION_BPS` sets the largest accepted difference (default 200), and `CHAINLINK_BSC_RPC_URLS=off` switches the check off. While the prices disagree, or while there is no fresh price from Chainlink, the server opens no new USD contracts. `priceGuard` in `/api/v1/health` shows why, and what was read where. Orders and offers stay where they are, and open contracts settle as usual.

When the oracle has signed nothing for ten minutes, Chainlink's price is what the page proposes for an early close of a contract in dollars, and the page says so. Where that price lies beyond a limit of the contract, the page proposes the limit, because the contract pays the same there. It counts only if both sides sign, and the bot does not sign while the oracle is silent. Chainlink never pays out a contract by itself.

### Abuse limits

Each client IP gets a token bucket per class of request: reads 600/min, writes 60/min, and 30/min for the endpoints that query the chain or run simulations (`/api/v1/chain/*`, `/api/v1/simulate`, and posting to `/api/v1/onchain-offers` or `/api/v1/options`). Over the limit the API answers `429` with `Retry-After`. WebSocket connections are capped at 20 per IP and 1,000 in total. All limits are set in `.env` (`RATE_LIMIT_*`, `WS_MAX_PER_IP`, `WS_MAX_TOTAL`; `0` turns one off), and `RATE_LIMIT_EXEMPT_IPS` lifts them for trusted bots such as a market maker running next to the server. The client IP comes from `X-Forwarded-For` only through proxies matched by `TRUST_PROXY` (default: loopback and private networks, which covers the bundled nginx and Caddy).

### Data and backups

The server keeps all state in one SQLite database, `DATA_DIR/optn-hedge.db`. A database of the earlier TypeScript server opens as it is. Every change is written in a transaction with `synchronous=FULL` before the API answers, and a cleared batch is stored together with its orders, contracts and series state or not at all.

A consistent online copy is written to `BACKUP_DIR` (default `DATA_DIR/backups`) at start-up and every `BACKUP_INTERVAL_MS` (default 6 hours); the newest `BACKUP_KEEP` copies (default 28) are kept. To restore, stop the server, remove every file that begins with `optn-hedge.db`, and copy a backup to `optn-hedge.db`. Copy the backup directory to another machine as well.

### Without Docker

The server can also serve the web app itself:

```bash
npm run build
cargo build --locked --release -p optn-server
SERVE_WEB_DIST=true ./target/release/optn-server
```

Every setting is an environment variable; [.env.example](.env.example) lists them. A value the server cannot read stops it at the start, with the name of the setting.
