# How market makers would price and hedge AnyHedge on a P2P BCH orderbook, and the free-option problem in two-party funding (as of Dec 2026)

Research notes for OPTN Hedge. Data was pulled on 2026-12-07 at about 22:25 UTC; the Binance server timestamp was 1796682359. The local GP snapshot `currentPremiumsV2.json` has timestamp 1796573241, which is 2026-12-06 16:07 UTC. The web search tool was not used. All data comes from public exchange REST endpoints, arXiv, IACR ePrint, 10101's blog and the vendored AnyHedge library on disk.

Local files cited:
- `L1` = `docs/archive/live-snapshots/currentPremiumsV2.json`
- `L2` = `.../live-snapshots/liquidityServiceInformation.json`
- `L3` = `.../live-snapshots/oracleMetadata.json`
- `L4` = `vendor/anyhedge-library/lib/util/funding-util.ts` (package `@generalprotocols/anyhedge` 2.1.0)

## Q1. Economics: what an AnyHedge pair is, how to price the premium, and the CEX funding and basis reference points

### Takeaway
An AnyHedge hedge+long pair is a BCH-margined USD forward with knock-out bounds. The hedge leg pays exactly like a short position of N USD in an inverse (coin-margined) BCH/USD contract. A maker should price the premium as four parts:

- expected perpetual funding over the term, times the maker's hedge notional (with sign);
- plus a charge for the knock-out and gap risk;
- plus the cost of the free option during funding;
- plus capital, fees and margin.

BCH has **no listed dated futures** on the major venues in Dec 2026, so the funding curve has to be inferred from perpetual funding alone. Recent perp funding has been close to zero or slightly negative. Six-month average annualised funding was −6% to +4% depending on venue and window.

### Cited Findings
**Contract terms (GP liquidity service, archived)** — [L2]
- USD oracle `02d09db0…2818`: nominal 100 to 66,000,000 units; duration 7,200 s to 16,416,000 s (2 h to 190 d).
- Low-liquidation multiplier 0.165 to 0.8713. High-liquidation multiplier 1.1477 to 6. `hedgeFixedHighLiquidationPriceMultiplier` = 10.
- Settlement service at `api.anyhedge.com`. Oracle relay at `oracles.generalprotocols.com`.

**Oracle cadence** — [L3]
- The USD oracle (`SOURCE_NUMERATOR_UNIT_CODE` USD) has `ATTESTATION_PERIOD` 60000 ms, so one price per 60 s, and `ATTESTATION_SCALING` 100. Operator: General Protocols.
- Snapshot prices: USD oracle 178.44, oracle `02bb…` 165.42, BTC-denominated oracle 0.003839. — [L1]

**Which venues list BCH derivatives (live API queries, 2026-12-07)**

| Venue | What is listed | Source |
|---|---|---|
| Binance USDⓈ-M | `BCHUSDT` and `BCHUSDC` perpetuals only, no BCH quarterly | [fapi exchangeInfo](https://fapi.binance.com/fapi/v1/exchangeInfo) |
| Binance COIN-M | `BCHUSD_PERP` only ($10 contracts). BTC, ETH, BNB and XRP do have 261225 and 270326 quarterlies | [dapi exchangeInfo](https://dapi.binance.com/dapi/v1/exchangeInfo), [dapi premiumIndex](https://dapi.binance.com/dapi/v1/premiumIndex?pair=BCHUSD) |
| OKX | `BCH-USDT-SWAP`, `BCH-USD-SWAP` (inverse), and one odd linear future `BCH-USD_UM_XPERP-310530` (alias "this_five_years", listed 2026-05-27, expiry 2031-05-30) | [OKX instruments](https://www.okx.com/api/v5/public/instruments?instType=FUTURES&uly=BCH-USD) |
| Bybit | `BCHUSDT` linear, `BCHPERP` (USDC), `BCHUSD` inverse perpetual; no dated BCH futures | [Bybit instruments](https://api.bybit.com/v5/market/instruments-info?category=linear&baseCoin=BCH) |
| Kraken Futures | `PF_BCHUSD` (flexible perpetual) only | [Kraken instruments](https://futures.kraken.com/derivatives/api/v3/instruments) |
| Deribit | Empty result for BCH futures | [Deribit get_instruments](https://www.deribit.com/api/v2/public/get_instruments?currency=BCH&kind=future) |
| Bitget | `BCHUSDT` perpetual, 8 h interval, funding cap ±2% | [Bitget](https://api.bitget.com/api/v2/mix/market/current-fund-rate?symbol=BCHUSDT&productType=usdt-futures) |
| BitMEX | API returned HTTP 403 (CloudFront block). Status in 2026 is **UNVERIFIED** | [BitMEX API](https://www.bitmex.com/api/v1/instrument/active) |

**Open interest snapshot (2026-12-07 ~22:25 UTC, mark ≈ $188)**

| Venue / contract | Open interest | Source |
|---|---|---|
| Binance `BCHUSDT` | 208,132 BCH (≈ $39 M at $188, my multiplication) | [OI](https://fapi.binance.com/fapi/v1/openInterest?symbol=BCHUSDT) |
| Bybit `BCHUSDT` | $22.08 M; 24 h turnover $15.4 M; funding cap 0.66% | [ticker](https://api.bybit.com/v5/market/tickers?category=linear&symbol=BCHUSDT) |
| OKX `BCH-USDT-SWAP` | $17.54 M | [OI](https://www.okx.com/api/v5/public/open-interest?instType=SWAP&instFamily=BCH-USDT) |
| Binance `BCHUSD_PERP` | 289,762 contracts (≈ $2.9 M at $10/contract) | [OI](https://dapi.binance.com/dapi/v1/openInterest?symbol=BCHUSD_PERP) |
| OKX `BCH-USD-SWAP` (inverse) | $1.79 M | [OI](https://www.okx.com/api/v5/public/open-interest?instType=SWAP&uly=BCH-USD) |
| Kraken `PF_BCHUSD` | 4,865 BCH (≈ $0.9 M); 24 h volume $735 k | [tickers](https://futures.kraken.com/derivatives/api/v3/tickers) |
| Bybit `BCHUSD` inverse | 616,762 USD contracts | [ticker](https://api.bybit.com/v5/market/tickers?category=inverse&symbol=BCHUSD) |

**Current funding rates (per funding interval)**

| Venue / contract | Rate | Source |
|---|---|---|
| Binance `BCHUSDT` | −0.005466% / 8 h (`interestRate` component 0.01%) | [premiumIndex](https://fapi.binance.com/fapi/v1/premiumIndex?symbol=BCHUSDT) |
| Binance `BCHUSD_PERP` | −0.015993% | [dapi](https://dapi.binance.com/dapi/v1/premiumIndex?pair=BCHUSD) |
| OKX `BCH-USDT-SWAP` | Last settled −0.01844% | [history](https://www.okx.com/api/v5/public/funding-rate-history?instId=BCH-USDT-SWAP&limit=30) |
| OKX `BCH-USD-SWAP` | Current −0.00608%; settled −0.01413%; cap ±1% | [OKX](https://www.okx.com/api/v5/public/funding-rate?instId=BCH-USD-SWAP) |
| Bybit `BCHUSDT` | −0.00717% | Bybit ticker above |
| Bybit `BCHUSD` inverse | +0.01% | Bybit inverse ticker above |
| Bitget `BCHUSDT` | −0.0079% | Bitget above |
| Kraken `PF_BCHUSD` | Relative −0.00075% / h | Kraken tickers above |

**Historical funding averages (my arithmetic on the API data)**

| Venue | Window | Mean per interval | Annualised | Other | Source |
|---|---|---|---|---|---|
| Binance `BCHUSDT` | 500 periods, 2026-06-24 to 2026-12-07 | +0.000256% / 8 h | +0.28% | 42% of periods negative; min −0.0709%, max +0.0259% | [fundingRate](https://fapi.binance.com/fapi/v1/fundingRate?symbol=BCHUSDT&limit=1000) |
| Binance `BCHUSDT` | Last 270 periods (~90 d) | — | +0.40% | — | same |
| OKX `BCH-USDT-SWAP` | Last 100 periods, from 2026-11-04 | −0.0058% / 8 h | −6.4% | — | [OKX](https://www.okx.com/api/v5/public/funding-rate-history?instId=BCH-USDT-SWAP&limit=100) |
| Bybit `BCHUSDT` | Last 200 periods | — | +0.57% | Many prints at the +0.01% clamp | [Bybit](https://api.bybit.com/v5/market/funding/history?category=linear&symbol=BCHUSDT&limit=200) |
| Kraken `PF_BCHUSD` | 2,160 hourly prints from 2026-09-08 | — | +3.6% | — | [Kraken v4](https://futures.kraken.com/derivatives/api/v4/historicalfundingrates?symbol=PF_BCHUSD) |

**Perp basis**
- Binance `BCHUSDT` perp vs index, daily, 2026-12-01 to 12-05: −0.04% to −0.10%, so the perp traded slightly below the index. — [Binance basis](https://fapi.binance.com/futures/data/basis?pair=BCHUSDT&contractType=PERPETUAL&period=1d&limit=5)
- The same series shows the index falling from 212.5 to 158.0 between 2026-12-01 and 12-05. — same source

**Volatility (Binance spot `BCHUSDT` klines, my calculation)**

| Measure | Annualised value | Source |
|---|---|---|
| 365 daily log returns (2025-12-07 to 2026-12-07) | 78.3% | [1d klines](https://api.binance.com/api/v3/klines?symbol=BCHUSDT&interval=1d&limit=366) |
| Last 90 days | 97.2% | same |
| Last 30 days | 101.5% | same |
| Largest absolute daily log move | 25.7% (not annualised) | same |
| Last ~1,000 one-minute returns | 107% (sd 0.148% per minute; largest single minute 0.85%) | [1m klines](https://api.binance.com/api/v3/klines?symbol=BCHUSDT&interval=1m&limit=1000) |

### Inferences
**Replication**
- The hedge receives N USD worth of BCH at maturity. That is economically long N USD, short BCH, settled in BCH. It is the same payoff as shorting N USD of an inverse (coin-margined) BCH/USD perp: Binance `BCHUSD_PERP`, OKX `BCH-USD-SWAP`, Bybit `BCHUSD`.
- So a maker on the **long** side against a hedge taker can neutralise delta statically by shorting inverse-perp contracts worth N USD. A maker on the **hedge** side against a long taker can go long the same notional.
- Linear USDT perps (deeper liquidity) need dynamic rebalancing, because the BCH-denominated payoff is convex in USD terms.

**Premium formula.** For tenor T and hedge notional N:

> premium ≈ −s · E[∫ funding dt] · N + knock-out and gap reserve + free-option cost + (execution + capital + oracle-basis) margin

- s = +1 when the maker's hedge is a short perp, i.e. the maker took the long side against a hedge taker. A short perp collects funding when funding is positive.
- s = −1 when the maker's hedge is a long perp, i.e. the maker took the hedge side against a long taker.

With the funding seen in Dec 2026 (about −6% to +4% a year), the carry term is only about ±0.5% of notional over 30 days. The flat costs (spread, gas) and the risk terms should dominate the premium.

**No term structure to anchor to.** There are no listed BCH quarterlies on Binance, OKX, Bybit, Deribit or Kraken. Makers must assume that perpetual funding persists, and should widen quotes as tenor grows. Long tenors also carry the most knock-out and gap risk.

**Venue choice.** Liquidity is concentrated in Binance, Bybit and OKX USDT perps (about $79 M combined OI). Inverse perps, which are the exact match for AnyHedge, are much thinner at about $5 M combined.

### Gaps
- No CoinGlass or Coinalyze aggregate was fetched, so cross-venue OI totals are my own sums of three or four venues.
- BitMEX BCH listing and 2026 status: **UNVERIFIED** (HTTP 403).
- Funding on Hyperliquid, Gate and HTX for BCH was not fetched.

## Q2. Reading GP's archived premium snapshot (`currentPremiumsV2.json`)

### Takeaway
GP charged hedge takers almost nothing:

- Short tenors cost +0.57 units.
- 3–7 days was exactly 0.00.
- 14 days and longer was mostly **negative**: GP paid hedgers −0.04 to −0.96 units.

GP charged long takers a premium that scales almost exactly with (leverage − 1) and rises steeply with tenor, from 1.84 units at 2 h to 18.05 units at 180 d for a 2x long.

Two facts point to the values being **basis points**, not percent:
1. Values reach 199.89 (takerShort, size tier 500, 7.77x), which is impossible as a percent of collateral.
2. The per-unit-notional curve for longs (about 1.8 bps fixed, about 0.4% a year at long tenors) fits the near-zero perp funding.

The file does not document its units, so **UNVERIFIED**.

### Cited Findings (all from [L1], USD oracle `02d09db0…2818`)
**File structure.** Keys run: `fees → {takerHedge, takerShort, takerLong} → size tier {0.1, 1, 10, 100, 500} → taker leverage → counterparty leverage → duration (s) → {liquidityPremium, settlementServiceFee, total}`.
- The taker-leverage key is always "1" for hedges.
- Durations: 7200, 86400, 259200, 604800, 1209600, 2592000, 5184000, 7776000, 10368000, 15552000 s, i.e. 2 h, 1 d, 3 d, 7 d, 14 d, 30 d, 60 d, 90 d, 120 d, 180 d.
- Example: hedge, tier 1, 2 h → `{liquidityPremium 0.58, settlementServiceFee 0.04, total 0.62}`.

**takerHedge, tier 1.** The liquidity premium does not depend on the counterparty long's leverage.

| | 2 h | 1 d | 3 d | 7 d | 14 d | 30 d | 60 d | 90 d | 120 d | 180 d |
|---|---|---|---|---|---|---|---|---|---|---|
| Liquidity premium | 0.58 | 0.28 | 0.00 | 0.00 | −0.04 | −0.72 | −0.12 | +0.98 | −0.30 | −0.95 |
| Settlement fee (vs 2x long) | 0.04 | 0.11 | 0.18 | 0.26 | 0.36 | 0.50 | 0.67 | 0.80 | 0.91 | 1.08 |

- The settlement fee is higher when the counterparty long uses lower leverage: 2.64 at 180 d against a 1.2x long, 0.79 against a 7.77x long.
- Net totals are negative at 30 d (−0.22), 120 d and 180 d.

**takerHedge by size tier (2 h premium)**

| Tier | 0.1 | 1 | 10 | 100 | 500 |
|---|---|---|---|---|---|
| 2 h premium | 0.57 | 0.58 | 0.62 | 1.12 | 3.62 |

At tier 500 every tenor is positive: 3.62 at 2 h down to 0.77 at 30 d and 1.37 at 180 d.

**takerLong, tier 1, by long leverage** (counterparty-leverage key 2, liquidity premium)

| Long leverage | 2 h | 30 d | 60 d | 90 d | 180 d |
|---|---|---|---|---|---|
| 1.2x | 0.37 | 0.77 | — | 2.07 | 3.61 |
| 2x | 1.85 | 3.84 | 3.22 | 10.36 | 18.05 |
| 3x | 3.71 | 7.69 | — | — | 36.12 |
| 5x | 7.46 | 15.43 | — | — | 72.28 |
| 7.77x | 12.74 | 26.21 | — | — | 122.36 |

- The ratio to the 2x row is 0.2 / 1 / 2 / 4 / 6.77, which is exactly (L − 1). So the premium is a rate on the maker's hedge notional (N = (L − 1) × long collateral), quoted per unit of the long's collateral.
- The per-unit-notional curve (2x row): 1.84 at 2 h, 1.79 at 1 d, 1.71 at 3 d, 2.37 at 7 d, 3.04 at 14 d, 3.84 at 30 d, 3.22 at 60 d, 10.36 at 90 d, 16.08 at 120 d, 18.05 at 180 d.

**takerShort, tier 1.** The premium scales with short leverage (≈ k/2 against the 2x row).
- 2x short: 1.44 (2 h), 0.00 (3–7 d), −0.72 (30 d), 2.55 (90 d), −1.37 (180 d). It has the same sign pattern as the hedge row.
- 7.77x short: 5.80 at 2 h.

**Large size is priced to deter.**
- Tier 500, 7.77x short: 199.89 at 2 h, 141.33 at 180 d.
- Tier 500, 7.77x long: 127.19 at 2 h, 198.19 at 180 d.
- Several low-counterparty-leverage combinations are missing at tier 500, which suggests capacity limits.

### Inferences
**The asymmetry is an inventory signal.** GP, acting as LP, was structurally **short BCH**, because most users were long takers (BCH Bull's product). Each hedge taker gave GP *long* BCH exposure that offset that inventory. GP therefore paid hedgers (negative premium) instead of paying to hedge on a CEX, while charging longs for the funding and risk of adding to the short.

**What a negative premium at long tenors means.** The maker values the offsetting exposure above zero. Either it saves the maker hedging carry (the maker would otherwise pay positive funding on a long perp, or forgo cash-and-carry basis), or it reduces knock-out and capital usage. It is the AnyHedge equivalent of negative funding paid to the scarce side. A P2P orderbook with no LP should expect the same thing: whichever side is scarce (usually hedgers) earns the premium.

**Units.**
- In bps, the long-side carry is about 3.8 bps per 30 d (≈ 0.47% a year) and about 18 bps per 180 d (≈ 0.37% a year). This matches the +0.3% to +0.6% a year Binance/Bybit funding averages in Q1. The flat 1.7–1.8 bps at short tenors looks like a fixed execution or spread charge.
- In percent, a 2 h, 2x long would pay 1.84%, which is implausible.

**The curve is lumpy.** Premiums jump around between tenors (hedge 60 d −0.12, 90 d +0.98, 120 d −0.30; long 60 d is below 30 d, then jumps 3x at 90 d). This suggests bucketed or interpolated inputs rather than a smooth funding model. A new maker should not copy it point for point.

### Gaps
- What the size-tier keys measure (0.1 to 500, possibly thousands of USD nominal) is **UNVERIFIED**.
- What the counterparty-leverage key means for takerLong (possibly the hedge's high-liquidation or short leverage) is **UNVERIFIED**. Premiums barely change across it.
- The unit (bps vs percent) and the base it applies to are **UNVERIFIED**. No GP pricing document was fetched.

## Q3. Inventory and risk management for a maker

### Takeaway
A maker can hedge delta close to exactly with inverse perps. The risks that remain are:

1. Knock-out: early settlement at the liquidation bound, which forces the maker to unwind the perp at the same time.
2. Gap through the low bound: the hedge side is under-collateralised, which is a short-put-like loss for whoever holds the hedge leg.
3. Oracle-vs-exchange basis: the GP oracle prints once per 60 s, while CEX marks are continuous.
4. Funding drift over long tenors.
5. Oracle continuity after GP retires new contracts on 15 Dec 2026. The retirement date comes from the coordinator's brief and was not verified independently.

### Cited Findings
- **Oracle cadence**: the USD oracle publishes one attestation every 60,000 ms. — [L3]
- **Bounds in the GP service**: low-liquidation multiplier as low as 0.165 (long ≈ 1.2x) and as high as 0.8713 (≈ 7.77x). The hedge's high bound is fixed at 10× start price. — [L2]
- **BCH can gap far enough to matter**: largest daily log move in the past year was 25.7%; the index fell from 212.5 to 158.0 (−26%) between 2026-12-01 and 12-05. — [Binance klines](https://api.binance.com/api/v3/klines?symbol=BCHUSDT&interval=1d&limit=366); [Binance basis](https://fapi.binance.com/futures/data/basis?pair=BCHUSDT&contractType=PERPETUAL&period=1d&limit=5)
- **Funding caps** set the worst-case carry per interval: Bybit `BCHUSDT` 0.66%; OKX `BCH-USD-SWAP` ±1%; Bitget ±2%. — [Bybit](https://api.bybit.com/v5/market/tickers?category=linear&symbol=BCHUSDT); [OKX](https://www.okx.com/api/v5/public/funding-rate?instId=BCH-USD-SWAP); [Bitget](https://api.bitget.com/api/v2/mix/market/current-fund-rate?symbol=BCHUSDT&productType=usdt-futures)
- **Spot index vs exchange-specific prints** diverge slightly: Binance mark 188.13 vs index 188.24; Kraken last 187.82 vs index 188.28. — [Binance](https://fapi.binance.com/fapi/v1/premiumIndex?symbol=BCHUSDT); [Kraken](https://futures.kraken.com/derivatives/api/v3/tickers)

### Inferences
**Knock-out.** Picture a maker who is long against a hedger and short the perp. If price falls to P0·l, the contract liquidates: the maker's long collateral goes to the hedger. The maker must buy back the perp short at about the same price.
- Slippage plus the timing gap between oracle and exchange is the cost.
- Liquidation happens on a settlement transaction after an oracle message, so the maker must watch the oracle feed, not exchange prices.

**Gap risk.** A maker on the **hedge** side, against a long taker, is protected only down to P0·l. Below that, the hedge receives all the collateral, which is worth less than N USD. It behaves like a short down-and-in put with strike P0·l.
- At 7.77x (l ≈ 0.87) a 13% gap is enough. Over the past year a 25% daily move occurred.
- Makers should charge far more as leverage rises, as GP did, with long premiums growing in proportion to (L − 1).

**Basis and stale quotes.** The start price is the oracle print, up to 60 s old. A taker who watches the CEX has a latency edge. The same gap appears at maturity and liquidation.
- Makers can hedge on the venues closest to the oracle's sources. The GP oracle's source composition was not verified.

**Operational and capital.** A maker needs posted margin on the CEX plus BCH collateral locked on-chain for the full tenor. That double use of capital is a real cost and should be priced at the maker's cost of capital times collateral times T.

### Gaps
- Which exchanges and weights the GP oracle uses is not documented in the files reviewed: **UNVERIFIED**.
- Whether an oracle continues to operate after 15 Dec 2026 is outside this note's scope.

## Q4. The free-option problem in two-party atomic funding

### Takeaway
In AnyHedge funding, the start price is fixed in the contract parameters before signatures are exchanged. The vendored library signs funding inputs with **SIGHASH_ALL | ANYONECANPAY | FORKID** ([L4] line 256–258). So whoever holds the other party's signed input and broadcasts last owns an at-the-money option. That option lasts until the first signer double-spends its funding UTXO.

At BCH's 78% (1-year) to 107% (recent 1-minute) annualised realised volatility, a 60 s window is worth about **4.3 to 5.9 bps of the hedge nominal N**. Relative to the long's collateral it is about (L − 1) times that. It grows to about 10–13 bps at 5 minutes.

Mitigations that work **with AnyHedge v0.12 unchanged**, because they all act on the funding transaction rather than the contract script:
- a coordinator that holds signatures back and broadcasts (10101's approach);
- a short TTL with self-revocation by double-spending the input;
- a symmetric price-tolerance check at broadcast;
- charging the option value in the premium or a bond.

Covenant-held offer UTXOs need a new covenant layer; the contract itself can stay the same.

### Cited Findings
**Academic framing**
- Han, Lin, Yu, "On the optionality and fairness of Atomic Swaps" (AFT'19, ePrint 2019/896).
  - Models the HTLC atomic swap as an American call option **without premium**.
  - Using Cox-Ross-Rubinstein pricing, estimates the fair premium at **2%–3% of asset value for cryptocurrencies vs ~0.3% for stocks and fiat**, over HTLC timelock horizons of hours or more.
  - Proposes premium-bearing swap protocols. Bitcoin-script chains need "a simple opcode". — [ePrint 2019/896](https://eprint.iacr.org/2019/896)
- Xue & Herlihy, "Hedging Against Sore Loser Attacks in Cross-Chain Transactions" (PODC'21, arXiv 2105.06322).
  - A sore loser attack is a party halting midway and leaving others' assets locked. It cannot be fully eliminated, but it can be reduced to an arbitrarily low level.
  - Fix: as in classical finance, the option buyer pays a **premium** to compensate the party whose assets are locked. The paper covers two-party swaps, n-party swaps, brokered commerce and auctions, plus "bootstrapping premiums". — [arXiv 2105.06322](https://arxiv.org/abs/2105.06322); [HTML](https://arxiv.org/html/2105.06322v2)
- Mazumdar (2022): an HTLC swap "is like the American call option without premium"; the initiator can wait and abandon. — [arXiv 2211.15804](https://arxiv.org/abs/2211.15804)
- Singh, Ribeiro, Mandal (2025), "4-Swap".
  - Hedged atomic swaps raise the transaction count from 4 to 6, which adds new griefing surface. "Grief-Free Swap" brings it down to 5.
  - 4-Swap claims grief-free and bribery-safe swaps in 4 transactions. — [arXiv 2508.04641](https://arxiv.org/abs/2508.04641)

**Practical: 10101 (Bitcoin DLCs)**
- 10101 defines the problem as the second signer's "unique ability to delay the trade while monitoring the prevailing exchange rate". The signer completes if the rate moved in their favour, otherwise lets it expire. 10101 notes it "has been exploited in the past".
- 10101's fix: "the coordinator connects two traders with each other holding back both signatures until all signatures are available."
- The coordinator is also each user's direct counterparty: "your direct counterparty will always be the 10101 coordinator". — [10101: What is the 10101 coordinator?](https://10101.finance/blog/what-is-the-10101-coordinator)
- 10101 wound down operations by 3 Nov 2024. The founder cited weak market appreciation for self-custody and lack of investor support. — [10101 is shutting down](https://10101.finance/blog)

**BCH signing primitives**
- Hash types: SIGHASH_ALL 0x01, NONE 0x02, SINGLE 0x03 (signs only the output at the same index). ANYONECANPAY lets a signature cover only its own input. FORKID 0x40 is required.
- HF-20230515 added token data to the preimage and **SIGHASH_UTXOS (0x20)**, which commits to all spent UTXOs. — [documentation.cash: Transaction Signing](https://documentation.cash/protocol/blockchain/transaction/transaction-signing)

**AnyHedge library behaviour** — [L4]
- `signTransactionP2PKH` uses `allOutputs | singleInput | forkId`, "so that extra inputs may be added by other participants".
- `UnsignedFundingProposal = {contractData, utxo}`; `SignedFundingProposalP2PKH` adds `{publicKey, signature}`.
- GP's example flow (`examples/liquidity-provider.js` lines 166–181): the taker creates and signs a funding proposal over a "manufactured" dependency UTXO and sends it to the LP, which completes and broadcasts.

**Volatility inputs** (from Q1): 78.3% (365 d daily), 97.2% (90 d), 101.5% (30 d), 107% (1-minute, ~1,000 obs). — [Binance klines](https://api.binance.com/api/v3/klines?symbol=BCHUSDT&interval=1d&limit=366)

### Inferences
**Option value calculation.** ATM option ≈ 0.3989 · σ · √(T / 31,536,000 s) × exposure. The last signer's *incremental* exposure from entering is about ±N USD of BCH, whichever side they are on, since walking away leaves them in their prior BCH position.

| Window | σ = 78% | σ = 97% | σ = 107% |
|---|---|---|---|
| 60 s | 4.29 bps | 5.34 bps | 5.89 bps |
| 300 s | 9.60 bps | 11.94 bps | 13.17 bps |
| 600 s | 13.57 bps | 16.88 bps | 18.62 bps |
| 3,600 s | 33.25 bps | 41.35 bps | 45.61 bps |

- Relative to the long's collateral, multiply by (L − 1). Example: 5x long, 60 s, σ = 78% gives ≈ 17 bps.
- This is the same order as GP's whole 2 h–30 d premium (Q2, if bps). So **an unmitigated 60 s window could exceed the fair carry premium**.
- Add the oracle staleness edge of up to 60 s on top.
- Han et al.'s 2–3% figure is for HTLC horizons of hours to days and should not be applied to a 60 s window.

**Who holds the option in the GP flow.** The taker signs first, so the LP (last signer and broadcaster) held it. GP was trusted. In a P2P book, the last signer is a stranger.

**Mitigations compatible with v0.12, ranked**

1. **Coordinator that holds signatures back** (10101 model).
   - How: both parties send ANYONECANPAY|ALL-signed inputs to the OPTN server. The server checks both, assembles, and broadcasts at once. Neither party ever sees the other's signature first.
   - Already supported, because the library signs ANYONECANPAY|ALL.
   - Residual risks: (a) the coordinator holds the option, so trust is required; publish broadcast logs. (b) A party can race a double-spend of its own input between sending and broadcast. Detect this with first-seen mempool policy and DSProofs, and penalise by reputation.
2. **Short TTL with self-revocation.** The first signer double-spends its manufactured UTXO if the funding transaction is not seen within X seconds. This caps the option at the X-second value in the table. It costs one extra transaction.
3. **Symmetric price tolerance at broadcast.** Both clients, or the coordinator, refuse to broadcast if the latest oracle price differs from the start price by more than k bps. That truncates the payoff to roughly ≤ k bps.
4. **Price it.** The maker quotes premium ≥ option value, or the last signer posts a small bond or premium in the Han et al. / Xue–Herlihy sense.
   - A bond paid inside the funding transaction does nothing, because it is only paid if funding happens. It needs a separate prior transaction.
5. **Covenant-held offer UTXO (needs new code, contract unchanged).** The maker locks collateral in a CashScript covenant that can only be spent into an AnyHedge v0.12 output whose start price is a fresh signed oracle message (introspection + `OP_CHECKDATASIG`). The taker can then fill alone, and the maker loses the ability to walk away.
   - Feasibility **UNVERIFIED**: the covenant would have to rebuild the contract's locking-bytecode hash with the start price filled in from the oracle message.
6. **Partial-signing variants.** SIGHASH_SINGLE|ANYONECANPAY lets a party commit only to its paired output (an "offer" pattern). But AnyHedge needs both parties' inputs to fund one contract output, so ALL|ANYONECANPAY, as the library already uses, is the right base.
   - Whether SIGHASH_UTXOS may be combined with ANYONECANPAY: **UNVERIFIED** (not fetched).

### Gaps
- I did not find the Herlihy/Xue numeric premium sizing or the Han et al. CRR parameters (timelock length, volatility) beyond the abstract. The PDFs were not fetched.
- The "exploited in the past" incident behind 10101's footnote was not identified.
- Whether a covenant can recompute an AnyHedge v0.12 P2SH32 address in-script within VM limits is unverified.

## Q5. Bootstrapping liquidity without LP tokens

### Takeaway
The evidence base found here is thin.

- Hyperliquid pays maker rebates of −0.001% to −0.003%, tiered by share of maker volume.
- Academic work on designated market makers (DMMs) suggests DMMs do provide liquidity even in sell-offs (2026 arXiv paper).
- The closest precedent, 10101's coordinator-as-counterparty DLC exchange, shut down in 2024 for commercial reasons.

For OPTN, the practical levers are:
- a premium that clears the scarce side, as GP did by paying hedgers;
- small maker rebates funded from the settlement fee;
- named makers with quote obligations (minimum size, maximum spread, uptime), who in return receive fee rebates.

### Cited Findings
- **Hyperliquid perps** maker-rebate tiers by 14 d weighted maker-volume share: >0.5% earns −0.001%, >1.5% earns −0.002%, >3.0% earns −0.003%. Rebates are "paid out continuously on each trade". HIP-3 "growth mode" cuts protocol fees and rebates by 90%. — [Hyperliquid docs: Fees](https://hyperliquid.gitbook.io/hyperliquid-docs/trading/fees)
- **DMMs during extreme moves**: "Do designated market makers provide liquidity during downward extreme price movements?" (arXiv, Feb 2026) uses audit-trail data. The abstract (truncated in my fetch) reports that DMMs do provide liquidity rather than leaning with the wind. — [arXiv 2602.01817](https://arxiv.org/abs/2602.01817)
- **Agent-based simulation** (2024): DMMs improve liquidity and spreads; the effect depends on competition and incentive design. — [arXiv 2409.16589](https://arxiv.org/abs/2409.16589)
- **Quoting obligations** that cover only part of the trading day are mis-calibrated to intraday liquidity demand; the authors propose demand-aligned obligations. — [arXiv 1508.04348](https://arxiv.org/abs/1508.04348)
- **10101 (coordinator = LSP-like liquidity provider)**: expected coordinators to become a competitive market on "provided liquidity, smoothness of service operation and fees". The venture shut down by Nov 2024. — [10101 coordinator post](https://10101.finance/blog/what-is-the-10101-coordinator); [10101 blog](https://10101.finance/blog)
- **AnyHedge / BCH Bull**: AnyHedge "is the technology that powers BCH Bull", with longs up to 5x. — [anyhedge.com](https://anyhedge.com/)
  - The archived GP table quotes up to 7.77x. [L1] This differs from the website's 5x and is not reconciled.

### Inferences
- A P2P book without an LP will be one-sided: there are more longs than hedgers, as GP's pricing shows (Q2). Expect the clearing premium for hedgers to be positive for the hedger, i.e. longs pay. Show "premium to hedger" prominently.
- The cheapest bootstrap is likely one or two professional makers who hedge on Binance or Bybit perps. Give them rebates funded from the settlement fee, ask for minimum quote obligations per tenor and leverage bucket, and allow a coordinator-held-signature flow (Q4) so they are not picked off.
- Hyperliquid-scale rebates (0.1–0.3 bps) are too small to matter for AnyHedge ticket sizes. A per-contract fixed rebate is more relevant.

### Gaps
- Primary sources were not fetched for: classic DMM evidence (e.g. Menkveld & Wang on small caps; Bessembinder, Hao & Lemmon on affirmative obligations); Binance and OKX futures liquidity-provider programmes (the Binance FAQ returned HTTP 202 with no content); and documented failures of small-exchange DMM programmes. These remain **UNVERIFIED** and uncited.
- No data was found on any BCH-specific P2P derivatives orderbook (e.g. Detoken or others): **UNVERIFIED**.
- GP's 15 Dec 2026 retirement date came from the coordinator's brief and was not verified independently.
