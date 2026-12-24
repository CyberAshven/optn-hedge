# OPTN Hedge — Matching Engine, Liquidity & Oracle Plan

Status: proposal for discussion (OPTN Labs). Supersedes the ordering of `PRODUCTION_ROADMAP.md`, keeps its technical phases.
Scope: how OPTN Hedge matches AnyHedge v0.12 counterparties **without OPTN ever being the liquidity provider**, how makers get paid for providing liquidity, and how oracle risk is contained.

---

## 1. Position (what OPTN Labs is and is not)

The team discussion converged on four constraints. This plan treats them as hard requirements:

1. **OPTN is never the LP and never holds counterparty risk.** General Protocols (GP) acted as the AnyHedge liquidity provider and carried market risk and, per the team discussion, oracle-error risk (no public source found for reimbursements; see §7.3). OPTN carries neither.
2. **OPTN never takes custody.** Every contract is a 2-party AnyHedge v0.12 covenant funded atomically from the two traders' own wallets.
3. **OPTN's cost base is servers.** Revenue is the settlement fee output in the funding transaction, collected at funding time. No balance sheet, no reimbursement fund.
4. **The unique piece is the matching engine.** Compiling an AnyHedge contract is solved (vendored GP library). Matching two counterparties fairly, atomically and without free options is not; we know of no live P2P AnyHedge matching venue on BCH (Hedgy.cash was a hackathon prototype, §7.1).

What follows from (1)–(3): oracle failure and counterparty default must be handled by **contract design and protocol rules**, not by OPTN paying people back. Terms of use must say so plainly.

### 1.0 Team decisions (2026-12-11)

These settle the questions the team raised about company risk and extend the four constraints above:

5. **OPTN is a coordinator, not a party to any trade.** Traders and market makers take all market risk; market makers earn the spread; OPTN earns only the settlement fee. No LP, no custody, no reimbursement fund.
6. **OPTN does not sign settlement prices at launch.** Contracts lock to an existing public oracle key (GP's oracles.cash signers, assumed to keep publishing after BCH Bull stops; revisit if they stop). OPTN may mirror that oracle's already-signed messages (relaying adds no price risk). What stops new contracts on a wrong price is the comparison with Chainlink in the server (§6.1a), not a price that OPTN signs. `OPTN_ORACLE_PUBLIC_KEYS` stays empty in production. An OPTN-signed feed comes back only as one share of a threshold key with independent operators (§6.3), never as a single OPTN key.
7. **Target design is intents plus solvers.** Each trader locks funds once in an offer covenant that states the terms they accept (series, size, premium, price range, expiry). Solvers (OPTN's engine first, anyone later) pair compatible offers when the oracle price suits both and broadcast the funding transaction with no further action by either trader. This is Phase 7, moved ahead in §5.2. Today's flow, where both traders sign the funding transaction after a match, is the interim for chipnet and a capped mainnet canary. In the interim the book is already open: `GET /api/v1/orders` publishes every signed order, the API allows any origin, and every batch can be re-run with `optn-match` (done 2026-12-12). **Built 2026-12-22**, see Phase 7 in §5.2; both flows run side by side until the covenant is audited.

### 1.1 Timing: GP is leaving the market

General Protocols announced on 2026-11-30 that **BCH Bull is retiring: new contracts stop at 00:00 UTC on 15 December 2026**. Open contracts run to maturity, early close keeps working, and AnyHedge stays open source; GP is moving to XO ([GP on X](https://x.com/GeneralProtocol/status/2127419165120364758)).

Consequences for OPTN:

- From 15 Dec 2026 the main public AnyHedge venue with a house LP closes. (Whether GP's liquidity service keeps serving other integrators is not stated — ask.) BCH Bull users who want to hedge or go long will need a counterparty, and without a new house LP that means peer-to-peer matching. This is the opening for OPTN Hedge.
- GP chose to step away from running the venue and its LP, which supports this plan's "never be the LP" rule.
- **Oracle continuity is now the largest external risk.** The announcement does not say how long GP's price oracles keep signing. The catalog's `endingTimestamp` values (2027-01-15 for CNY/XAU/XAG/ETH/INR/PHP, 2028-04-15 for USD/EUR/BTC) are the only published commitment we have. Confirm directly with GP before launch (see §8).

---

## 2. What is actually being traded

An AnyHedge contract's start price is **not negotiated** — it is the oracle's signed price at the moment the contract is created. Given a fixed series, the only free variable between two counterparties is the **premium**: who pays whom, and how much, at funding time.

So the OPTN orderbook is a **premium book**, not a BCH price book. This is the same thing GP's liquidity service quoted (archived snapshot `docs/archive/live-snapshots/currentPremiumsV2.json`): for the USD oracle, GP's taker-hedge premium was positive at short durations (+0.87 at 2h) and negative at long durations (−1.06 at 60d) — i.e. at long tenors GP paid hedgers. The file does not state its units; values up to ~200 suggest basis points, not percent. That term structure is the starting reference for makers.

### 2.1 Standardised series

Free-form offers (any duration, any liquidation multiplier, any size) never meet each other. Liquidity must be concentrated into a small set of **series**, the way option exchanges list strikes and expiries:

| Field | Values (initial) |
| --- | --- |
| Oracle | USD only at launch; EUR/BTC after; others only if their oracle outlives the contract (see §1.1, §5.1) |
| Product | `HEDGE` (short 1x, high-liq 10x fixed), `LONG_2X` (low-liq 0.50), `LONG_4X` (low-liq 0.75), `SHORT_2X` (high-liq 2.0) |
| Tenor | 1d, 7d, 30d, 90d |
| Size unit | nominal USD lot (e.g. 10 USD), min lot ≥ oracle `minimumNominalUnits` |

Series id example: `USD-HEDGE-7D`. 1 oracle × 4 products × 4 tenors = 16 books at launch. Anything else stays possible as a **custom RFQ** (today's free-form offer flow), but is not matched by the engine.

Every order in a series has the same contract shape; the only price is `premiumBps` (positive = the short/hedge side pays the long side at funding; negative = the long side pays). Every fill becomes **one separate AnyHedge contract** between exactly two parties (AnyHedge is strictly 1:1), so a large order filled by three makers becomes three contracts in one or more funding transactions.

---

## 3. Matching engine: oracle-tick-aligned frequent batch auction

### 3.1 Why not continuous price-time matching

Continuous matching has two failure modes specific to AnyHedge:

- **Stale-oracle sniping.** The start price is the last oracle message (period: 60 s for every catalog oracle). If spot BCH has moved since that message, a taker can pick off makers whose premium was quoted against the old price. Makers either widen spreads or leave.
- **Speed races.** Continuous books reward latency, which a small BCH venue cannot police.

### 3.2 Design

- **Batch window = oracle period.** Orders for a series are collected during the window `[tick N, tick N+1)`. The batch clears **after** oracle message N+1 is published, and every contract in that batch uses **message N+1 as `startingOracleMessage`**. Nobody knows the start price when they commit, so stale-oracle sniping is not possible.
- **Uniform clearing premium.** Per series, find the premium that maximises matched volume (ties → minimise imbalance → closest to previous clearing premium). All fills in the batch pay/receive that one premium. Same price for everyone; no queue-jumping.
- **Allocation.** At the clearing premium, the side with excess volume is filled by time priority within the batch, then pro-rata, rounded down to whole lots. Remainders roll to the next batch if the order is still valid.
- **Determinism and auditability.** The engine is a pure function `clear(series, orders[], oracleMessage) -> fills[]`. Each batch publishes its input order set hash, the oracle message, and the fills. Anyone can re-run the batch and verify OPTN did not front-run or reorder. This is what lets a centralised server still be trust-minimised.
- **Cancels win.** A signed cancel received before the batch closes is always applied before new orders, so makers can pull stale quotes safely.
- **Signed orders.** Every order is signed by the trader's key (the same key later used as `mutualRedeemPublicKey`, or a separate session key bound by signature). Cancel = signed cancel. Replaces today's bearer `cancelToken`.
- **Proof of funds at order time.** Orders reference UTXOs (`txid:vout`) the signer controls; the server checks them live against Fulcrum and reserves them. An order without fundable UTXOs is rejected, which removes most griefing and spam without accounts.

### 3.3 Funding after a match: the free-option problem

After a match, the funding transaction must be signed by both peers. **The last signer holds a free option:** they can watch the price move and refuse to sign if the trade went against them. Neither the current code nor the existing roadmap addresses this.

This is a known problem in P2P Bitcoin derivatives: the 10101 DLC coordinator handled it by withholding every signature until all parties had signed (§7.2). OPTN does the same (the server never releases a partially signed funding tx), which stops one side from broadcasting alone but does not stop the last signer from walking away.

Size of the problem: the vendored AnyHedge library signs funding inputs with `SIGHASH_ALL|ANYONECANPAY`, so whoever broadcasts last holds an at-the-money option. At BCH's ~80–100% annualised volatility, a 60 s window is worth roughly **4–6 bps of the hedge size**. That is as large as GP's whole short-tenor premium. Also price it into the premium, and refuse to broadcast if the oracle price moved beyond a small threshold during signing.

Phase-1 mitigation (off-chain, no new contracts):

1. Short signing window (target 60 s, one oracle period). Non-signers' matches are voided; the honest side's order is automatically re-queued for the next batch.
2. Reliability score per key: fills signed / fills matched. Keys below threshold, or with any recent default, are throttled and then banned from the engine (by pubkey and by UTXO set).
3. Optional for makers: "taker signs first" — the taker's signed inputs are collected before the maker is asked, so the option shifts to the party that quoted the price (makers then carry reputational accountability).

Phase-3 fix (on-chain, removes the option entirely): **offer covenants** (§5.2). The maker's side is pre-committed on chain; the taker fills atomically in one transaction with nothing left to sign.

### 3.4 Lifecycle per fill

`matched → collecting_signatures → broadcast → funded (Fulcrum-verified exact covenant UTXO) → settled (liquidation | maturation | mutual redeem)`

Settlement through the `payout` function is **permissionless**: anyone holding two consecutive signed oracle messages can broadcast it, and the covenant fixes both outputs. OPTN's settlement watcher is a convenience, not a trust point — if OPTN disappears, users (or any third party) can still settle. Document this and ship a standalone "settle my contract" script.

---

## 4. Liquidity: incentives without an OPTN LP

Who provides liquidity, and why:

| Source | Why they quote | OPTN's role |
| --- | --- | --- |
| **Professional makers** (desk, bot, individual with a CEX account) | Earn premium + spread; hedge delta on a CEX perp; long-tenor longs often *pay* to hedgers (see GP term structure) | Provide a quoting API, reference bot, and fair matching |
| **Natural counterparties** (hedgers vs. leveraged longs) | They want the position; premium is the price of immediacy | Batch auction lets them meet without a dealer |
| **Third-party pools / vaults** (PUSD-style staking pool, a "lenders.cash" rules-based pool) | Depositors want yield and accept the vault's rules | **Not built or run by OPTN.** They plug in as an ordinary maker through the public API; their risk is theirs and disclosed by them |
| **Solvers** (phase 3) | Aggregate many small intents, net them, offset residual on a CEX; keep the spread | Run a competitive auction for bundles; never guarantee fills |

Mechanisms OPTN controls:

1. **Fee asymmetry.** The taker pays the settlement fee output; resting maker orders pay zero. Later, a maker rebate is simply an extra output in the same funding transaction paid out of the fee — no token, no treasury.
2. **Series concentration.** Few books (§2.1) so liquidity is not spread thin.
3. **Reference market-maker bot**, open source: quotes each series off a CEX funding-rate/basis feed, enforces inventory limits, signs orders. Lowers the barrier for the first 3–5 makers. OPTN publishes it but does not run it with OPTN money.
4. **Maker quality rules.** Minimum quote life (orders must rest ≥ 1 batch), cancel-rate limits, reliability score shown publicly next to each maker key.
5. **No liquidity-mining token.** Emissions attract mercenary volume and create an obligation OPTN cannot fund.

What OPTN explicitly will **not** do: run a house market maker, seed a pool with treasury funds, backstop failed fills, or reimburse oracle errors.

---

## 5. Roadmap from today's code

### 5.1 Phase 0 — Correctness fixes in the current MVP (days)

| Issue in current code | Fix |
| --- | --- |
| Oracle `endingTimestamp` is never enforced. CNY/XAU/XAG/ETH/INR/PHP oracles end **2027-01-15**, USD/EUR/BTC end 2028-04-15, while offers allow up to 180 d. A contract maturing after its oracle's end can never settle via `payout`; only mutual redeem can recover it. | Reject offers/takes where `maturity >= endingTimestamp − safety margin`; hide expiring oracles in the UI; force `enableMutualRedemption = true`. |
| `takeOffer` accepts a cached oracle tick without a staleness bound (`getCachedTick`). | Require a tick younger than 1 oracle period; superseded by §3.2 (next-tick start price). |
| `enrichOffer` falls back to a fabricated start price (`350 × scaling`) when no tick is cached. | Return "price unavailable" instead of fake estimates. |
| Offer cancel uses a bearer `cancelToken`. | Signed cancel (§3.2). |
| `makerPremiumBps` can push `longRequired`/`shortRequired` toward or below zero; funding math uses hard-coded `+600`/`+300` sat slack. | Validate both required amounts > dust; compute miner fee from actual tx size. |
| Taker has no proof of funds; anyone can lock an offer into `matched` with an address and pubkey. | UTXO proof at take/order time (§3.2). |
| `isSimpleHedge` is inferred from `highLiquidationPriceMultiplier >= 8` even for `short` mode. | Derive from product/series only. |

### 5.2 Phases

Status (Phases 1 to 3: 2026-12-10; Phase 7: 2026-12-22):
- Phase 7 built, not audited: `contracts/offer.template.cash` (768 bytes of code, cashc 0.14.0), transaction builders and signer-side checks in `crates/optn-core`, the indexer and matcher in the server (`crates/optn-server/src/offers.rs`), a web page, and takes by the reference market maker. Partial fills are included. Run on chipnet: a two-offer match with a partial fill (`4e517473…eab1`), a take by the bot of the rest (`293001a3…be64`), a partial take of a 2x long and a cancel (`b912cfa9…88af`, `33560247…d58f`), a refund of an expired offer by the server (`50ee9bde…6012`), and a contract opened by the covenant and settled at maturity (`dab47fd3…324c`, `90df3995…f72d`). Format and rules for other wallets and matchers: `docs/onchain-offers.md`.
- Phase 1 done: on-chain funding check, ordered oracle scan, automatic payout broadcast, external-spend detection, standalone `settle` command.
- Phase 2 done: `crates/optn-match` engine, wired into the server (`crates/optn-server/src/auction.rs`) with signed orders, Fulcrum proof of funds, per-tick batches and published transcripts.
- Phase 3 done: one-transaction funding (signing window, price-move guard, default handling, per-key reliability counters) and the web client over WizardConnect (`@wizardconnect/core` 0.2.11, `@wizardconnect/dapp` 0.2.8). Orders, cancels and coin commitments are authorised with never-mined proof transactions, since WizardConnect signs transactions only. Checked end to end against Riften Labs' wallet package over the live relay. Still to do: a run with real wallets (Paytaca/Selene) on chipnet, and CashConnect (see below).
- CashConnect (`cashconnect-v1`) runs over the same transport but the wallet builds transactions from dapp-supplied templates; one transaction funded by two wallets needs a template design (likely each side signing its inputs with ANYONECANPAY over fixed outputs). Not built yet.
- Choices made where the plan was open: HEDGE uses low liquidation 0.50; LONG series use high liquidation 10; SHORT_2X uses low liquidation 0.50; 1 lot = 10 units of the oracle currency; premium is in bps of the contract's nominal value at the start price; marginal orders are rationed by time priority (not pro-rata); a key is suspended at 3 funding defaults when it has more defaults than completed fundings.

| Phase | Deliverable | Depends on | Notes |
| --- | --- | --- | --- |
| **0** | Fixes above + series definitions + oracle-expiry guard | — | Small PRs, each with ±1 boundary tests |
| **1** | Fulcrum client, funding verification, **auto-broadcast** liquidation/maturation (roadmap Phase 1) | 0 | Needed before any real funds |
| **2** | **Matching engine v1**: signed orders, proof of funds, oracle-tick batch auction, published batch transcripts, deterministic test vectors | 0 | The unique OPTN component |
| **3** | Atomic collaborative funding + WalletConnect (roadmap Phase 2) wired to engine fills; signing window, reliability score | 1, 2 | Free-option mitigation lives here |
| **4** | Mutual early redemption (roadmap Phase 3) | 3 | Done 2026-12-10 (server + wallet panel). Early close at an agreed oracle price or refund; one side proposes and signs, the other signs the same tx; matches the AnyHedge library's tx byte for byte. Closed a live chipnet contract in tx `8cde00cb…76c6`. Real Paytaca/Selene signing of a contract input is not yet tested. |
| **5** | Chipnet public demo: 16 series, reference MM bot, 2–3 external makers | 3 | Demo milestone. Reference bot `crates/optn-mm` done 2026-12-12: quotes both sides, funds its own fills; a chipnet taker filled its quote and the contract funded in tx `cbe97a10…5e0c`. The self-trade rule now drops only orders that cross the same trader's own kept orders, so one key can quote both sides. |
| **6** | Persistence/hardening (roadmap Phase 4), mainnet canary (roadmap Phase 5) with low size caps | 5 | |
| **7** | **Offer covenants (on-chain intents)**: maker locks funds in a CashScript covenant that may only be spent into an AnyHedge v0.12 output whose parameters lie within the maker's signed bounds (series, premium, size, expiry), verifying the oracle start message with `checkDataSig` and recomputing the P2SH32 address in-script; maker can reclaim anytime with their key. Takers/solvers fill permissionlessly in one tx. Server becomes an indexer. **Output-reuse rule:** each offer input must be bound 1:1 to the output it checks (input index → output index, or a per-offer nonce in the contract), otherwise one taker output can satisfy two offers and steal from the second maker — the exact problem GP documented for calculated outputs (BCR topic 1423). | 6 | Removes free option and server trust in matching. **New contract → needs external audit.** Built 2026-12-22; the audit is still open. |
| **8** | Solver auction for bundles over offer covenants; optional on-chain solver bond covenant | 7 | Only if volume justifies it |
| **9** | **Option contract without an oracle** (§6.5): right to buy or sell BCH for a stablecoin token at a fixed strike, premium in BCH, writer offers it on chain like a Phase 7 offer | 7 | On chipnet since 2026-12-23 ([docs/options.md](docs/options.md)). New contract, needs an external audit |

**One-month demo = Phases 0, 2 and a minimal 3 on chipnet.**

**Order after the 2026-12-11 team decisions (§1.0):** finish Phase 6 hardening, then start Phase 7 (offer covenants) right away instead of waiting for usage; Phase 5's public demo and a capped mainnet canary can run on the interim two-signature flow meanwhile. Whether full mainnet waits for the audited covenant is an open team question (§8). Phase 8 still waits for volume.

Phase 7 design notes:
- A BCH contract cannot read the current time, and AnyHedge's oracle messages carry no proof they are the latest. A solver could therefore pick any signed price inside both traders' ranges. Bound this in the covenant: the start-price message's timestamp must be at or after the offer's `notBefore` and at or before its `expiry`, and its price inside the offer's range. Offers should be short-lived and re-posted, priced like limit orders.
- Bind each offer input to the AnyHedge output it checks (input index to output index), per the output-reuse rule in the table above.
- The settlement fee output and the solver's transaction fee must sit inside limits the offer signs, so a solver cannot take more than the trader agreed to.
- Partial fills put the rest back into the same covenant with fewer lots; the offer sets the smallest partial fill.
- The window an offer may be filled in is at most half the contract's duration and at most 7 days, so no fill can use a start price from close to maturity.
- A filler can still choose any signed price inside the window and the price range. The server only fills at the latest price; another matcher may not. Script cannot prevent this, so the range is the trader's limit price and the page says so.

### 5.3 Review of `PRODUCTION_ROADMAP.md`

Kept: Fulcrum/settlement, atomic funding, mutual redeem, persistence, mainnet checklist — all still correct, and the maturation `previousMessage` boundary logic matches `contract.cash`.

Changed:

1. **Missing core piece added.** The old roadmap has no matching engine — only "post offer / take offer". This plan makes it Phase 2.
2. **Free option and stale-oracle sniping added.** Neither was addressed.
3. **Rust sequencing.** The old plan rewrites everything in Rust before launch, including re-implementing AnyHedge contract compilation. Re-implementing an audited library adds risk before there are users. Proposal: write the **matching engine core in Rust from day one** (`crates/optn-match`: pure, deterministic, no I/O — exactly what Rust is best at), keep contract compilation on the vendored GP TypeScript library until a Rust port is proven byte-identical against its test vectors, then port the rest. Done 2026-12-23: `crates/optn-core` gives the same bytes as the library on its test vectors and on 300 random contracts, and the server is Rust. Since 2026-12-24 the oracle service is Rust as well.
4. **Oracle expiry** is a launch blocker the old plan did not mention.

---

## 6. Oracle strategy

Oracles cannot be made trustless; the goal is to make oracle risk **bounded, disclosed, and not OPTN's liability**. AnyHedge v0.12 verifies exactly **one** oracle public key with `checkDataSig`, so anything multi-party must either produce a single signature or require a new contract.

### 6.1 Now: GP oracles, pinned and disclosed

- Each contract binds one oracle pubkey; the UI shows which, who runs it, and its `endingTimestamp`.
- The server opens no new contracts when the newest price of the oracle is too old, or when it is too far from Chainlink's (§6.1a). This protects new contracts only; existing contracts settle on whatever the bound oracle signs.
- Terms: OPTN does not operate the oracle and does not reimburse oracle errors.

### 6.1a Implemented (2026-12-08): OPTN oracle basket, safe signer, fallback

**Key constraint:** an AnyHedge contract is locked to one oracle public key at creation. "OPTN oracle first, GP as fallback" therefore works only for *new* contracts (pick whichever oracle is healthy when the contract is created). Existing contracts settle only on their own oracle's signatures; their escape hatch is mutual redemption, now always enabled. Relay mirrors of the *same* key are safe failover, and every relay message's signature is now verified.

The oracle service (`optn-server oracle`, in `crates/optn-server/src/oracle/`) has:

- **Price basket** (`feeds.rs`, `basket.rs`): median of group medians over three groups. Real-USD books (Coinbase, Kraken, Bitstamp, Crypto.com; bid/ask mid). USDT books (Binance, OKX, Bybit), converted with the live USDT/USD median from Kraken, Coinbase and Bitstamp; dropped as a group on a de-peg beyond 1% or venue disagreement beyond 0.3%. Oracle networks: **Chainlink BCH/USD on BNB Chain** (proxy `0x43d80f61…7D41`, 900 s heartbeat, read by `eth_call`) and **GP's USD oracle** (signature checked). Rules: spread ≤ 0.5%, age ≤ 60 s (Chainlink ≤ 960 s), outliers > 1% from the preliminary median dropped, quorum ≥ 3 inputs including ≥ 2 real-USD, a jump > 10% needs two agreeing groups. If any rule fails, **the signer skips the tick** (safe for v0.12, which checks only consecutive price sequences). Pyth needs an API key and is not wired in yet. Both are inputs only: AnyHedge v0.12 verifies one key with `checkDataSig`, which cannot check a Chainlink report (see §6.4 for contracts that can).
- **Difficulty reference** (`difficulty.rs`): bitcoincashautist's model with the two formula errors in the post corrected and the Jan 2026 ASIC curve (L=700, k=8e-9, x0=2013379200). It reads difficulty and reward from a BCHN node: `USD/BCH = difficulty × 4295032833 / reward / (GH/J × 1e9) / 3.6e9 × USD per MWh`. Live check on 2026-12-07: ~$198 vs a market of ~$188 at $100/MWh. It measures BCH in **energy**, not dollars, and is only good to ~0.5x–3x (miners move between BTC and BCH; ASERT lags), so it is a **0.25x–4x sanity band**, never a settlement price.
- **Signer safety** (`signer.rs`). AnyHedge v0.12 accepts *any* two validly signed messages with consecutive price sequences, so two different messages under one sequence would let a trader choose the payout. Fixed: one signing operation at a time; state fsynced before a message becomes visible; halt on a failed write; refuse to start without the data of the key (unless explicitly a new key) or with the data of another one; after a start, sign nothing before a second relay has confirmed the last price; halt when that relay holds a price that was not signed here, or when the clock runs > 120 s behind the last signed timestamp. Metadata now follows the spec: −5 ENDING_TIMESTAMP (required), −6 scaling, −7 period. Previously scaling and period were sent as −53/−54, which the spec defines as source unit names.

**Oracle failover for new contracts (implemented):** priority is OPTN primary key → OPTN backup key (a separate signer instance on another host with its own key) → GP's public oracle. When an offer is taken, the server uses the first oracle of the offer's unit with a fresh, signature-checked price whose ending date leaves room for the contract, and locks the contract to that key. Config: `OPTN_ORACLE_PUBLIC_KEYS`, `OPTN_ORACLE_ENDING_TIMESTAMP`, `BACKUP_ORACLE_RELAY_URL`. **Production keeps `OPTN_ORACLE_PUBLIC_KEYS` empty (§1.0), so every contract locks to GP's key;** the OPTN-key path stays for chipnet testing and a future threshold key.

**Start-price check (implemented 2026-12-22, `crates/optn-server/src/guard.rs`):** the server compares the settlement oracle's BCH/USD price with Chainlink's (BNB Chain feed, read over `eth_call`) and opens no new contracts while they differ by more than 2% (`PRICE_GUARD_MAX_DEVIATION_BPS`). Since 2026-12-23 it also opens none while Chainlink cannot be read: a check that is skipped when it fails is no check. `/api/v1/health` shows the state. Open contracts are not affected.

Not done yet:
- Outage backfill by linear interpolation, plus spec notification messages.
- Threshold signing (§6.3).

### 6.2 Next: OPTN signer as an *additional* oracle option

The oracle service with a key publishes its own PriceOracle feed (median across exchanges, outlier rejection, monotonic sequences). Offered as a separate series family, not a silent replacement. Feed sources can include CEX APIs and off-chain reads of Chainlink/Pyth prices — **as inputs to the median only**.

### 6.3 Later: threshold-signed oracle (no contract change)

N independent operators run signers; a t-of-n **threshold Schnorr** protocol (FROST-style) produces one ordinary BCH Schnorr signature over the agreed median price message. To the v0.12 covenant it looks like a single oracle key, so the audited contract is unchanged, but no single operator can sign a false price. Open work: adapting FROST to BCH's Schnorr variant (2019 spec: `e = H(R.x ‖ P ‖ m)`, R with quadratic-residue y), operator set, liveness. Research item; needs review by someone who has implemented threshold Schnorr.

### 6.4 Later: multi-oracle contract (contract change)

A v0.12 fork verifying m-of-n oracle signatures (or taking the median of three signed prices) in-script. Simpler cryptography than 6.3 but a new contract → external audit required. Pick 6.3 or 6.4, not both.

**Chainlink reports on BCH (new, 2026-12):** Riften Labs verifies Chainlink's public BCH/USD reports in BCH script for Moria v2's oracle, Delphi v3: Keccak-256 and ECDSA in CashScript, a quorum of 6 of 16 pinned signers, and the median of their observations ([Coinspect audit, 2026-12-11](https://www.coinspect.com/doc/Coinspect%20-%20Smart%20Contract%20Audit%20-%20Riften%20Labs%20-%20Moria%20v2%20-%20v261211.pdf)). The verified price sits in an on-chain NFT that other contracts can read. This is the most promising settlement source after GP: no single signer, and no OPTN key.

It does not fit AnyHedge v0.12, which only accepts prices signed with one key. Using it means a settlement contract that reads the Delphi output, with its own audit. Points from the audit that such a contract has to handle: script cannot prove a report is the latest one, a report's clock may run up to 12 hours ahead, the price is not bounded, and a 2-of-3 multisig can write prices and replace signers. It is not needed to launch: GP's USD key is signed to end on 2028-04-15, so every series can open until 2028-01-13.

Needed from Riften before starting: the v3 token category, the layout of its commitment, the source, and whether outside contracts may rely on it.

### 6.5 No liquidation from the order book, and a contract without an oracle (decided 2026-12-22)

The team asked whether prices from our own order book could start liquidations, so that contracts would not depend on an oracle. No:

- A book price is moved by whoever trades in it. With a thin book that costs less than the contracts it would close. Moving the BCH side of the largest BCH stablecoin pool by 5% took about 13 BCH when we measured it.
- Venues that priced collateral from their own book have paid for it: Mango Markets lost over 100 million USD in 2022, and Binance paid out 283 million USD in October 2025.
- OPTN would then decide liquidations, which is the exact role the team does not want (§1.0).

So the order book only brings traders together. What does remove the oracle is a contract that needs no price: an **option settled by swapping coins** at a fixed strike. No oracle, no liquidation, nothing for OPTN to answer for. The writer locks BCH or stablecoin tokens, the holder pays a premium in BCH and may swap until the end, and after it anybody can send the coins back to the writer. [docs/contracts.md](docs/contracts.md) compares it with today's contract.

Both stay. The hedge contract is the only one that pays out dollars from BCH alone, so it launches with small limits and says plainly that an outside oracle settles it. The option contract runs on chipnet with a test token ([docs/options.md](docs/options.md)). Next are the choice of stablecoins and an audit.

### 6.6 Research: BCH hashrate as a price reference

bitcoincashautist's research (BCR topic 1426) derives a native "price in hashes" from difficulty and block reward, and with a fitted ASIC-efficiency model a BCH price in **MWh**; a USD figure needs a further energy-price index. It is coarse, energy-denominated and lagging, so it cannot *settle* contracts. The BCH VM cannot read block headers directly; BCA's WIP has headers supplied to a contract and written to an NFT commitment. Realistic use for OPTN: an off-chain **plausibility band** in the §6.1 circuit breaker; revisit if the on-chain version ships. See §7.

---

## 7. Prior art and sources

Raw research notes behind this plan (sources, live API samples, open gaps) are in [`docs/research/`](docs/research/).

Research done 2026-12-08. Every entry links a page that was opened; anything not confirmed is listed under "Not verified" rather than stated as fact.

### 7.1 Bitcoin Cash

| Prior art | What it shows | Lesson for OPTN | Source |
| --- | --- | --- | --- |
| **AnyHedge / BCH Bull (GP)** | GP's app sold AnyHedge contracts against a liquidity provider that quoted premiums; 36,000+ contracts, $230M+ volume; retiring, last new contract 14 Dec 2026 | House-LP model worked technically but GP is exiting; protocol remains open | [retirement FAQ](https://bchbull.com/retirement-faq), [GP announcement](https://x.com/GeneralProtocol/status/2127419165120364758), [user guide](https://bchbull.com/user-guide) |
| **GP on what AnyHedge needed** | "make a back end that can take the other side of the deals… recruit liquidity… figure out the market making algorithm that make that back end not run out of money"; Chainlink "just not at all compatible with UTXO" | Liquidity, not contracts, is the hard part; Chainlink is a feed source only | [GP Shorts: AnyHedge to BCH Bull](https://generalprotocols.com/media/shorts/anyhedge-to-bch-bull) |
| **AnyHedge v0.12 single-input rule** | `require(tx.inputs.length == 1)` exists to stop output re-use between contracts; GP lists nonce / index-binding / token-commitment fixes | Payouts cannot be batched; offer covenants (Phase 7) must bind inputs to outputs | [BCR topic 1423](https://bitcoincashresearch.org/t/1423) |
| **Jedex** (bitjson, demo) | Batched "ticks" with one clearing price per tick; parallel order "threads" to avoid UTXO contention; LP managed by an NFT; limit orders listed as future work | Batch clearing is native BCH prior art for §3.2; threads solve on-chain order contention for Phase 7 | [github.com/bitjson/jedex](https://github.com/bitjson/jedex), [blog](https://blog.bitjson.com/jedex-decentralized-exchanges-on-bitcoin-cash) |
| **BCH AMM designs survey** (Cauldron, Fex.cash, Jedex) + 2qx "open ask market" | Three live/demo AMMs, none solve MEV fully; 2qx proposes seller vaults anyone can fill if the seller is paid in the same tx | Seller-vault pattern is the direct template for offer covenants | [BCR topic 1408](https://bitcoincashresearch.org/t/cashtokens-amm-dex-designs/1408) |
| **Hedgy.cash** (BCH DevCon III) | Hackathon P2P AnyHedge orderbook with its own oracle server | Earlier P2P AnyHedge attempt; reference copy kept outside this repo in `optn-hedge-upstream-repos/hedgycash-reference` | [github.com/BCHDEVCON3/hedgycash](https://github.com/BCHDEVCON3/hedgycash) |
| **Paytaca Stablehedge** | Pooled BCH backs a stable token; part of the pool sits in 2x AnyHedge shorts | Example of a *third-party* pool acting as an AnyHedge participant — the kind of maker OPTN should let in, not run | [BCR topic 1504](https://bitcoincashresearch.org/raw/1504) |
| **bitcoincashautist: block difficulty as a price oracle** | Difficulty ÷ block reward gives a native "price in hashes"; with an ASIC-efficiency model, a BCH price in **MWh**; WIP permissionless on-chain version writing header data to an NFT | Real but coarse and energy-denominated; usable as a sanity band, not for settlement | [BCR topic 1426](https://bitcoincashresearch.org/t/research-block-difficulty-as-a-price-oracle/1426) |

### 7.2 Other chains

| Prior art | Mechanism | Lesson for OPTN | Source |
| --- | --- | --- | --- |
| **Frequent batch auctions** (Budish) | Discrete-time batches with uniform price remove latency "sniping" | Basis for §3.2 | [ericbudish.org/research](https://ericbudish.org/research) |
| **CoW Protocol** | Solvers compete per batch; uniform directional clearing prices; second-price-style rewards; rewards reduced for wins that fail to settle; solvers bonded, KYC'd, phased in (shadow → staging → production) | Phase 8 template; "penalise matched-but-unsettled" = our reliability score; phased maker onboarding | [rules](https://docs.cow.fi/cow-protocol/reference/core/auctions/competition-rules), [rewards](https://docs.cow.fi/cow-protocol/reference/core/auctions/rewards), [onboarding](https://docs.cow.fi/cow-protocol/tutorials/solvers/onboard) |
| **UniswapX** | Signed Dutch-auction orders; anyone can fill | Signed-order intents without an LP | [docs](https://docs.uniswap.org/contracts/uniswapx/overview) |
| **1inch Fusion** | Whitelisted resolvers who stake; Dutch auction; resolvers pay gas | Staked solvers only make sense at scale | [docs](https://help.1inch.io/en/articles/6800254-1inch-fusion-resolvers) |
| **Hashflow RFQ** | Makers sign firm quotes off-chain | Fits the custom-RFQ path for non-standard series | [docs](https://docs.hashflow.com/) |
| **dYdX v4** | Orderbook kept off-consensus in memory, matched by block proposer; short-term orders for makers | A trust-minimised off-chain book is normal practice | [architecture](https://dydx.exchange/blog/v4-technical-architecture-overview) |
| **Hyperliquid order handling** | Within a block, cancels are processed before new orders; maker rebates | Adopt: cancels received before batch close always win | [order book](https://hyperliquid.gitbook.io/hyperliquid-docs/hypercore/order-book), [fees](https://hyperliquid.gitbook.io/hyperliquid-docs/trading/fees) |
| **Hyperliquid HLP / JELLY (Mar 2025)** | Protocol vault inherited a manipulated position; ~$12M loss; validators force-settled the market | Why OPTN must never be the LP | [Halborn writeup](https://www.halborn.com/blog/post/explained-the-hyperliquid-hack-march-2025) |
| **GMX v1 (Jul 2025)** | $42M exploit drained the GLP pool | Pooled LP = shared blast radius | [Halborn writeup](https://www.halborn.com/blog/post/explained-the-gmx-hack-july-2025) |
| **10101 (DLC)** | Central coordinator as counterparty; handled the free option by withholding signatures until all parties signed; **shut down Sep 2024**: users preferred custodial convenience, no investor support | Free option is a known P2P-derivatives problem (§3.3); business risk is as real as technical risk | [coordinator](https://10101.finance/blog/what-is-the-10101-coordinator), [shutdown](https://10101.finance/blog/10101-is-shutting-down) |
| **DLC multi-oracle spec** | t-of-n oracles with bounded numeric disagreement; 2-of-3 and 3-of-5 practical | Reference model for §6.3/6.4 | [dlcspecs MultiOracle.md](https://github.com/discreetlogcontracts/dlcspecs/blob/master/MultiOracle.md) |
| **Chainlink OCR** | Quorum signs one report; contract verifies quorum and uses the median | Same shape as §6.3 threshold signer | [docs](https://docs.chain.link/architecture-overview/off-chain-reporting) |
| **Pyth** | Confidence interval per price; integrators must enforce freshness themselves | Circuit breaker in §6.1: halt on stale price or wide disagreement | [best practices](https://docs.pyth.network/price-feeds/best-practices) |
| **UMA optimistic oracle** | Bonded proposals, dispute window, vote on disputes | Possible later fallback for disputed settlements; not needed for v1 | [docs](https://docs.uma.xyz/protocol-overview/how-does-umas-oracle-work) |

### 7.3 Not verified (do not cite yet)

- Whether GP keeps the oracles.cash signers running after BCH Bull's last contract settles — **ask GP directly**.
- Any incident where GP reimbursed losses caused by an oracle error (raised in the team discussion; no public source found).
- Cauldron's and Fex.cash's current design details beyond the BCR survey; ParityUSD/PUSD staking pool and Moria/MUSD oracle design.
- `lenders.cash` (dead link; Bliss 2024 mention) and BCH Blaze hackathon intent projects.
- Whether bitcoincashautist's research was BCRF-funded.
- Existing multi-oracle (`m-of-n checkDataSig`) AnyHedge-style contracts on BCH.

---

## 8. Open questions for the team

0. ~~Ask GP about oracle continuity.~~ Decided 2026-12-11: assume GP's oracles keep publishing and launch on them; revisit if they stop (§1.0).
1. Launch oracle set: USD only, or USD + EUR + BTC?
2. Series list and lot size — are 16 books right for the demo?
3. Signing window length (60 s proposed) and default policy (warn → throttle → ban).
4. Fee schedule split between taker fee and future maker rebate.
5. Which external makers can we line up for chipnet (target 3)?
6. Phase 7 offer covenant is written; who audits it, and on what budget? Until then mainnet runs capped (`MAX_ORDER_LOTS`).
7. Which stablecoin tokens may the option contract (§6.5) be written in on mainnet, and who audits it together with the offer covenant?
8. Oracle path after GP (signed end 2028-04-15): 6.3 (threshold, no contract change) or 6.4 (new contract, with Delphi v3 and Chainlink reports as the candidate)?
