# OPTN Hedge — Mainnet Production Roadmap (Rust-First Architecture)

> **Update 2026-12-08:** Phase order, the matching engine, liquidity incentives and oracle strategy are now defined in [`MATCHING_ENGINE_PLAN.md`](MATCHING_ENGINE_PLAN.md). The technical phases below still apply; that plan sets their order and adds the missing matching-engine phase.

This document tracks everything required to take **OPTN Hedge** from its current self-contained MVP (`v0.1.0`) to a hardened, real-money **Bitcoin Cash Mainnet** production platform.

**Core Engineering Principle:** All new backend services, protocol engines, Electrum networking, transaction builders, persistence layers, and oracle infrastructure will be built in **Rust** (`crates/` Cargo workspace) for memory safety, deterministic concurrency, low latency, and zero-dependency binary deployment. The audited AnyHedge v0.12 CashScript covenant bytecode in `vendor/anyhedge-contracts` remains the canonical on-chain contract ABI, and `apps/web` remains the React/Vite browser client.

---

## Current Status (`v0.1.0` MVP Baseline)

| Component | Status | Notes |
| --- | --- | --- |
| Vendored AnyHedge v0.12 & PriceOracle assets (`vendor/`, `docs/archive/`) | Complete | 100% self-contained, zero external Git dependencies (`npm run check:vendor`) |
| Local duration-based settlement fee schedule (`crates/optn-core`) | Complete | Deterministic local math, zero external fee API calls, env-driven recipients |
| Matching engine (`crates/optn-match`) + order API (`crates/optn-server`) | Done | Rust batch auction per oracle tick, signed orders, proof of funds, published batch transcripts; stored in SQLite with per-IP rate limits since 2026-12-12 |
| Price oracle relays with failover (`crates/optn-server`, `apps/oracle`) | Done | The server tries each relay in turn, checks every signature and goes back to the first. The relay and signer in `apps/oracle` are still TypeScript |
| Web dApp (`apps/web`) | MVP | Live simulator, 9-oracle tickers, orderbook, contracts view, docs/audit PDFs |
| Atomic Collaborative P2P Funding + WizardConnect | Done | Both traders fund one transaction from their wallets; signing window, price-move guard, default handling; verified on chipnet. Real Paytaca/Selene run still to do |
| Electrum/Fulcrum UTXO Verification & Auto-Broadcast Settlement | Done | Funding checked on chain; liquidation/maturation payouts broadcast automatically; verified on chipnet (maturation payout tx `d1059588…1475`) |
| On-chain offers (offer covenant, indexer, matcher, web page, bot takes) | Built, not audited | CashScript covenant in `contracts/`; every spending path tested in the BCH 2026 VM and against the vendored library; fills, takes, cancel, refund and settlement run on chipnet 2026-12-22. Needs an outside audit before the size cap is lifted |
| Start-price check against Chainlink | Done | No new contracts while the settlement oracle and Chainlink's BCH/USD differ by more than 2%, or while Chainlink cannot be read |
| Deployment check (`optn-server preflight`) | Done | Payout addresses, Electrum servers, oracle age and end date, price check, database, backups, size cap |
| CI (`.github/workflows/ci.yml`) | Done | Rust, web and oracle relay, contract rebuild, and Docker images on every pull request |
| Mutual Early Redemption (Cooperative Close) | Done | Server + wallet panel; verified on chipnet; real-wallet contract-input signing still to test |
| Production Hardening (SQLite, rate limits, HTTPS, backups) | Done | One SQLite database written in transactions, with scheduled online backups. Per-IP rate limits, WebSocket caps, security headers and a Caddy HTTPS edge (automatic certificates). Chipnet end-to-end runs done |
| Server in Rust (`crates/optn-server`) | Done 2026-12-23 | One binary with the API, the books, funding and settlement. It replaced the TypeScript server, opens its database as it is and keeps its API |
| Option contract without an oracle ([docs/options.md](docs/options.md)) | On chipnet since 2026-12-23 | Written, sold, used, taken back and sent home through the page and the server, with a free test dollar. Before mainnet: an outside audit and a choice of dollar tokens |

---

## Rust Workspace Layout

```text
optn-hedge/
├── Cargo.toml                        # Rust workspace root
├── crates/
│   ├── optn-core/                    # Contract math, AnyHedge v0.12 and offer scripts, transactions, signatures, checks
│   ├── optn-match/                   # Batch auction engine and its CLI
│   ├── optn-mm/                      # Reference market maker
│   ├── optn-wasm/                    # optn-core for the page, as WebAssembly
│   └── optn-server/                  # API, order books, Electrum client, funding, settlement, database
├── apps/oracle/                      # Oracle relay and signer (TypeScript, to be ported)
├── apps/web/                         # React/Vite frontend (options use optn-core as WebAssembly; the rest of its contract math follows)
├── vendor/                           # Vendored AnyHedge v0.12 & PriceOracle references/test vectors
└── docs/archive/                     # Whitepaper PDF, Numerical Analysis Audit PDF
```

The phases below were written before the code. Where they name other crates (`optn-bch`, `optn-anyhedge`, `optn-electrum`, `optn-funding`, `optn-settlement`, `optn-store`), the work is now in `optn-core` and `optn-server`.

---

## Phase 1 — Rust Electrum Client & Automated On-Chain Settlement (Blocker #1)

**Goal:** Eliminate trust in user-submitted TXIDs and make contract liquidation and maturation broadcast automatically on Bitcoin Cash without manual intervention.

### Deliverables
1. **`crates/optn-bch` & `crates/optn-anyhedge`**
   - Implement BCH transaction parsing/serialization, CashAddr (`p2pkh`, `p2sh20`, `p2sh32`), `SIGHASH_ALL | SIGHASH_FORKID` (BIP-143 + CashTokens/BCHVM 2023+ introspection preimage), and Schnorr signature verification.
   - Implement AnyHedge v0.12 parameter validation, P2SH32 locking bytecode derivation, and liquidation/maturation unlocking script assembly directly in Rust.
   - Cross-check every contract address, payout calculation, and raw settlement transaction **byte-for-byte** against vendored `vendor/anyhedge-library` test vectors, including `+/- 1` satoshi and `+/- 1` price boundary tests (`ANYHEDGE_DUST_LIMIT = 1332`, low/high liquidation edges, maturity timestamp boundaries).

2. **`crates/optn-electrum`**
   - Native async Electrum/Fulcrum JSON-RPC client over TLS (`tokio` + `rustls`), supporting multiple configured servers (`ELECTRUM_SERVERS`) with health scoring and automatic failover.
   - Core operations:
     - `verify_contract_funding(contract_address, expected_payout_sats, expected_fee_outputs)` — verifies on-chain UTXO existence, exact satoshi value, and unspent status.
     - `watch_scripthash(scripthash)` — live notification of funding confirmations and spends.
     - `broadcast_transaction(raw_tx_hex)` — idempotent broadcast with mempool/already-spent handling.

3. **`crates/optn-settlement`**
   - Replaces the JS stub watcher with a Rust daemon that:
     - Continuously verifies `awaiting_funding` contracts on Electrum and promotes them to `funded` only once the exact covenant UTXO is verified on-chain.
     - Polls Primary → Fallback oracle relays for every funded contract.
     - On **liquidation** (`startTimestamp <= tick.ts < maturityTimestamp` and `price <= lowLiq || price >= highLiq`): builds and broadcasts the liquidation spend transaction.
     - On **maturation** (`tick.ts >= maturityTimestamp`): fetches the exact boundary attestation pair (`previousMessage` with `ts < maturityTimestamp` and `settlementMessage` with `ts >= maturityTimestamp`) required by the AnyHedge v0.12 covenant, builds the maturation spend transaction, and broadcasts it.
     - Records `settlementTxId`, retries transient Electrum errors with exponential backoff, and confirms final on-chain spend before marking `settled`.

### Acceptance Criteria
- Unit tests match vendored AnyHedge v0.12 contract addresses and settlement transactions byte-for-byte.
- Chipnet test contract funds, triggers liquidation/maturation against a live oracle tick, and settles on-chain automatically via `optn-settlement`.

---

## Phase 2 — Atomic Collaborative P2P Funding + WalletConnect v2 (Blocker #2)

**Goal:** Ensure Maker and Taker fund each P2SH32 contract in a **single atomic transaction** via real BCH wallets so neither peer can ever be left stuck in a half-funded contract.

### Deliverables
1. **`crates/optn-funding` (Rust Collaborative Funding State Machine)**
   - Session lifecycle per matched contract: `collecting_inputs` → `awaiting_signatures` → `broadcasting` → `funded` (with automatic expiry/rollback if either peer times out).
   - Both Maker and Taker submit their input outpoints (`txid:vout`) and change CashAddress.
   - Server verifies every submitted UTXO live via `optn-electrum` (exists, unspent, sufficient satoshis, not double-committed to another active funding session).
   - Deterministically constructs the unsigned collaborative funding transaction:
     - Inputs: Maker UTXOs + Taker UTXOs
     - Outputs:
       1. P2SH32 AnyHedge v0.12 covenant output (`payoutSats`)
       2. OPTN settlement fee output(s) (computed locally, respecting the `1332`-sat dust floor)
       3. Maker change output (if above dust)
       4. Taker change output (if above dust)
   - Generates a WalletConnect `bch_signTransaction` payload (`sourceOutputs` + transaction template) for each peer to sign **only their own inputs** (`SIGHASH_ALL | SIGHASH_FORKID`).
   - Verifies both peers' input signatures in Rust, merges signed inputs into the final raw transaction, and broadcasts atomically via `optn-electrum`.

2. **WalletConnect v2 Integration (`apps/web`)**
   - Integrate WalletConnect v2 BCH (`bch:bitcoincash` / `bch:bchtest`) compatible with **OPTNWallet**, **Cashonize**, and **Paytaca**.
   - Automatic retrieval of user's CashAddress, compressed public key, and UTXOs for offer posting, taking, and atomic signing.
   - Gate the local browser "Generate Test Keypair" option strictly to dev/chipnet mode (`VITE_NETWORK !== 'mainnet'`) so mainnet users can never send funds to a throwaway browser key.
   - Real-time collaborative funding progress modal (UTXO check → waiting for counterparty signature → signed → broadcast TXID).

### Acceptance Criteria
- Two independent wallets match an offer and fund one AnyHedge v0.12 contract in a single atomic transaction on Chipnet.
- If either peer disconnects or refuses to sign, zero funds leave either wallet and the session expires cleanly.

---

## Phase 3 — Mutual Early Redemption (Cooperative Close)

**Goal:** Allow Maker and Taker to exit a funded contract early at a mutually agreed settlement price before maturity, using AnyHedge v0.12's `mutualRedeem` path.

### Deliverables
1. **`crates/optn-funding` Mutual Redemption Coordinator**
   - Either counterparty proposes an early-close payout split (defaulting to current live oracle price or a negotiated custom price).
   - Builds the unsigned AnyHedge v0.12 `mutualRedeem` transaction spending the covenant UTXO directly to `shortPayoutAddress` and `longPayoutAddress`.
   - Collects Schnorr signatures from `shortMutualRedeemPublicKey` and `longMutualRedeemPublicKey`, verifies both signatures against the covenant preimage in Rust, and broadcasts via `optn-electrum`.
2. **Frontend Cooperative Close UI (`apps/web`)**
   - "Propose Early Close" button on funded contracts in `ContractsPage`, real-time WebSocket notification to the counterparty, and one-click accept/sign via WalletConnect v2.

### Acceptance Criteria
- Funded Chipnet contract closes cooperatively prior to maturity with both parties receiving their agreed payouts on-chain.

---

## Phase 4 — Rust Persistence, Server Consolidation, Security & Rust Oracle

**Goal:** Harden storage, API security, anti-spam protection, and operational reliability for 24/7 mainnet uptime.

### Deliverables
1. **`crates/optn-store` (SQLite WAL Database)**
   - Replace flat JSON persistence with SQLite (WAL mode, atomic transactions, schema migrations). Done, in `crates/optn-server/src/store.rs`.
   - Tables: `offers`, `contracts`, `funding_sessions`, `settlement_attempts`, `oracle_messages`, `audit_events`.
   - Automated scheduled snapshots/backups to durable volume storage.

2. **`crates/optn-server` (Axum HTTP + WebSocket Server)**
   - Consolidate the API, WebSocket orderbook, funding sessions, and settlement status into a single statically compiled Rust binary (`axum` + `tokio`), replacing the Node.js runtime in production.
   - **Signed Offers (Anti-Spam):** Require Makers to sign offer creation and cancellation payloads with their compressed public key (Schnorr/ECDSA), eliminating spoofed offers and orderbook flooding without custody or accounts.
   - **Rate Limiting & Validation:** Per-IP and per-pubkey rate limits (`tower-governor`), strict typed payload validation, bounded WebSocket backpressure, and structured JSON logging (`tracing`).
   - **Metrics & Health:** `/api/v1/health` and internal `/metrics` (Prometheus format: active oracle source, failover count, open offers, funded contracts, pending settlements, Electrum peer latency).

3. **`crates/optn-oracle` (Rust Self-Hosted Price Oracle)**
   - Port `apps/oracle` into a lean Rust binary supporting both:
     - **Relay Mirror Mode:** Mirrors and persists signed PriceOracle messages for existing catalog pubkeys to SQLite, serving instant local failover.
     - **Signer Mode:** Aggregates median BCH/USD (and additional pairs) across multiple exchange feeds with outlier rejection, signs standard 16-byte Schnorr PriceOracle messages, and guarantees strictly monotonic persisted sequences.

4. **Infrastructure & Edge Security**
   - Multi-stage Dockerfiles producing minimal `distroless` / `scratch`-class Rust runtime images.
   - TLS termination (Caddy or Nginx + Let's Encrypt) with strict CSP headers, CORS origin pinning, and WebSocket `wss://` upgrade.

---

## Phase 5 — Chipnet Dry-Run & Mainnet Launch Checklist

Before opening OPTN Hedge to public mainnet users, every item below must pass:

- [ ] **Protocol Cross-Verification:** Rust `optn-anyhedge` contract compilation, fee outputs, and settlement scripts match vendored `vendor/anyhedge-library` byte-for-byte across Hedge, Leveraged Long, and Leveraged Short test matrices (including `+/- 1` boundary cases).
- [ ] **Chipnet Full Lifecycle Test:**
  - [ ] Post offer (signed via WalletConnect v2) → Take offer → Atomic collaborative funding broadcast → Electrum UTXO verification.
  - [ ] Automated on-chain **liquidation** broadcast & confirmation.
  - [x] Automated on-chain **maturation** broadcast & confirmation (verifying `previousMessage` boundary proof).
  - [ ] Cooperative **mutual early redemption** broadcast & confirmation.
  - [ ] Oracle Primary outage → automatic Fallback failover → automatic Primary recovery.
- [ ] **Security & Supply-Chain Audit:**
  - [ ] `cargo audit` and `cargo deny` pass with zero critical advisories.
  - [ ] `supply-chain-guard` passes with `0 hits`.
  - [ ] Zero private keys, WIFs, or personal payout addresses in git history or public API responses.
  - [ ] Browser test-key generator disabled in mainnet builds.
- [ ] **Outside audit of the offer covenant** (`contracts/offer.template.cash`).
- [ ] **Mainnet Canary:**
  - [ ] `preflight` passes with the production `.env`, and `MAX_ORDER_LOTS` is set.
  - [ ] Deploy to production server with `.env` payout recipients configured.
  - [ ] Execute one small-value real BCH Hedge contract from match → atomic funding → maturation/mutual close and verify every on-chain output on a block explorer.
  - [ ] Enable automated SQLite backups and uptime alerts (server, Electrum peers, settlement watcher, oracle relay).
