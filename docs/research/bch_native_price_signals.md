# BCH-native on-chain price signals as an independent reference for a BCH/USD oracle (as of 2026-12-08)

Research scope note: websearch was not used (known-failing); all findings come from direct fetches of primary sources (bitcoincashresearch.org JSON/raw API, BCHN docs + BCHN source on GitLab, Moria docs search index, ParyonUSD docs, FRED CSV, Blockchair stats API). About 25 tool calls were used. Images and charts in the forum posts could not be viewed, so fit-quality claims below are the author's qualitative words only.

## Q1. bitcoincashautist (BCA) "Research: Block difficulty as a price oracle": exact formulas, constants, intended use, on-chain WIP design, replies

### Takeaway
BCA's model is: price of BCH in hashes = difficulty / (subsidy + fees). Dividing by a logistic ASIC-efficiency curve (GH/J) gives energy per BCH, and multiplying by a $/MWh figure gives an implied BCHUSD. The constants were refit in Jan 2026 (L=700, k=8e-9, x0=2013379200; upper bound x0=1959638400). The author only claims "not perfect, not bad", with better tracking from about 2018 on. The stated goal was a self-contained **minimum relay fee** algorithm, plus a header oracle for trustless hashrate/hashprice derivatives. The goal was never a precise USD oracle.

### Cited Findings
**Definitions (post #1, 2024-11-13, edited 2024-12-13)** — [BCR topic 1426 raw](https://bitcoincashresearch.org/raw/1426); [JSON](https://bitcoincashresearch.org/t/1426.json)
- The header holds a 4-byte `compressed_target` laid out as `{3 byte mantissa}{1 byte exponent}`, with `target = mantissa * 2^((exponent - 3) * 8)`. A valid block needs `block_hash <= target`.
- Chainwork contribution per block = expected hashes = `2^256 / (target + 1)`. Cumulative chainwork decides the "longest" chain.
- `max_target` is the genesis target, `compressed_target = 0xffff001d` (BCA's byte order. Bitcoin Core-style RPC shows this as bits `1d00ffff`).
- BCA writes "Difficulty is defined as `target / max_target`". **This is inverted in the post.** The standard definition is `max_target / target`. The BCHN RPC example `"bits" : "1d00ffff"` matches difficulty 1 at max_target. Implement `difficulty = max_target / target`.
- "Difficulty of 1 is then equivalent to chainwork of 4295032833, which is equal to 4.29 gigahashes." (4295032833 = 2^48/65535 ≈ 2^32.) So expected hashes per block ≈ `difficulty * 4295032833`.

**Price in hashes**
- "We postulate that each block is a price point, where the full block reward (subsidy + fees) is exchanged for the hashes. The network is the buyer, and miners are the sellers." "The DAA functions as an automatic market maker (AMM)." — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426)
- `BCHGH price = difficulty / (subsidy + fees)`. "Each block header & coinbase TX is then a native price oracle for BCHGH." Strictly, this is in difficulty-units per BCH. Multiply by 4.295 to get GH/BCH. — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426)

**ASIC efficiency logistic curve: original 2024 fit**
- `asic_efficiency = 700 / (1 + e^(-9.67E-09 * (x - 1931558400)))`, unit **GH/J**, x = unix epoch seconds. Fit to [hashrateindex.com/rigs](https://hashrateindex.com/rigs) data fetched 2024-11-08. 700 is the asymptote, "roughly corresponding to 0.5nm tech (further 10x improvement from current 5nm tech)". k was chosen to match the slope on a log scale, and x0 was set to fit the data points. — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426)
- Asked why 700 (post #3, 2024-11-15): "700 is a nice round number roughly 10x from where we are now with 5nm tech, and just a guess…" BCA cites Burg & Ausubel's bi-logistic Moore's-law paper (PLOS ONE). — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)

**ASIC efficiency curve: refit (post #13, 2026-01-16)** — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json); data gist: [A60AB5450353F40E/edfae4c0…](https://gist.github.com/A60AB5450353F40E/edfae4c0e4dd855dfa36dac82714282e)
- `asic_efficiency = L / (1 + e^(-k * (x - x0)))`, x = unix epoch time, result in GH/J.
- **Fit: L=700, k=8e-9, x0=2013379200. Upper bound: L=700, k=8e-9, x0=1959638400.**
- BCA notes that the 2021–2022 ASIC shortage bid up the price of hashes for about a year, and that this did not happen in 2024–2025.

**Energy and USD conversion**
- `BCHMWH price = (difficulty / asic_efficiency) / (subsidy + fees)`. As written this formula is missing the 4295032833 hashes-per-difficulty factor and the J→MWh factor (3.6e9 J/MWh). These must be added for real units. — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426)
- The USD conversion used the FRED **Global price of Energy index, series id `PNRGINDEXM`**, read as "$100/MWh in 2016" (index 2016=100 treated as $/MWh). BCA compared against coinmarketcap prices for BCH and BTC. — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426); [FRED PNRGINDEXM](https://fred.stlouisfed.org/series/PNRGINDEXM)
- Latest PNRGINDEXM values: 2026-06: 198.80, 2026-07: 198.70, 2026-08: 215.48, 2026-09: 256.54, **2026-10: 269.88** (monthly, about 1–2 months lag). — [FRED CSV](https://fred.stlouisfed.org/graph/fredgraph.csv?id=PNRGINDEXM)

**Accuracy statements (qualitative only, no numeric error stats given)**
- "Not perfect, not bad. Before 2015, the mining market and ASIC development was still immature… Since it caught up, we can observe better correlation between inferred and actual." — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426)
- "Of course there'd be discrepancy, because in reality ASICs don't magically and smoothly get replaced for latest model and with 0 costs. Also, miner's average energy cost is not equal to world average energy cost… not so much discrepancy from 2018 onwards." (post #6) — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)

**Intended use: minimum relay fee**
- "Use of difficulty price oracle for minimum relay fee algorithm": set the min fee in watt-hours, e.g. **0.1 Wh/byte**, and convert to sats using the **ATH of BCHMWH**, so the fee only ratchets down as price makes new highs. BCA says this "would keep the min. fee under $0.01". A free-floating (current-price) variant was also charted. — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426)

**On-chain WIP design (header oracle)**
- 2qx (post #8, 2024-11-22) sketched a CashScript `TargetOracleVault`. The NFT commitment is `hash (32) | time (4) | target (4)`. `step(header)` checks that prev_hash in the header equals the stored hash, then writes `hash256(header) + time+target`. `step_back` (reorg) is a TODO. `use()` lets anyone read the oracle if they return the NFT. — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)
- BCA (post #9): the WIP is in Bitauth IDE ([import-gist e75ebe3a…](https://ide.bitauth.com/import-gist/e75ebe3a09d9edd6bb8d1b62536380f9)). — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)
  - It uses three contracts. A **funder** collects fees. A **builder** parses headers and updates the oracle NFT. A **replicator** emits immutable copies for consumers, and the replicator fee goes to the funder.
  - The builder verifies PoW against target, verifies DAA updating, and checks timestamp > MTP. "in order to fool the oracle someone would have to spend real PoW".
  - There is no reorg support. Instead, each update outputs the new state plus a "bud" (a copy of the old state) that can extend an alternative tip. Buds expire.
  - NFT commitment: `height + H(H(firstState) + H(lastState))`. Each state = headerHash, height, timestamp, daaTimestamp, daaBits, cumulativeChainwork, mtpState.
  - The builder epoch is 1 week, aligned with BTC's 2-week DAA. The main build targeted **BTC headers**, and a BCH version with ASERT verification also exists. The aim is hedges on future hashes/hashprice.
  - **Limitation:** it "can't reliably extract total fees because that'd require parsing coinbase transactions… impossible to parse due to VM limits". Suggested fixes: header/aggregate introspection, streaming hash opcodes, or coinbase size limits (see also the BCR "RFC: Limit Coinbase TX Size", topic 1602).
- BCA (post #17, 2026-03-18) proposes a Merkle Mountain Range accumulator for spot-proving past headers and chainwork: [A60AB5450353F40E/mmr-accumulator](https://github.com/A60AB5450353F40E/mmr-accumulator). — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)
- 2qx and ABLA (posts #19–20, Nov 2026): the SAFA AuxPoW merge-mined token covenant checks each header's difficulty against the BCH ASERT schedule, so BTC work doesn't count. It runs on **chipnet only** (tSAFA, 4 threads, claims since block 330017). It is research/PoC. 2qx: "if it works, the baton could be modified to require the main chain compact target bits, which would make it an anyone-can-spend chain difficulty oracle." Code: [CyberAshven/BitcoinCash-p2poolv2 safa.cash](https://github.com/CyberAshven/BitcoinCash-p2poolv2/blob/alpha/p2poolv2_safa/safa.cash). — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)
- BCA's BCH Bliss 2026 article "The Hidden Economy Inside Every Block" (post #18) is linked as [column2026.pdf](https://bitcoincashpodcast.com/column2026.pdf). I downloaded the attachment, but it is image-only (no text layer, no OCR available here), so its contents are **not reviewed**.

**Replies and critiques**
- Kilian: reused/old ASICs used for heating show non-price-driven hashrate. Expects accuracy to improve over time. — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)
- Jonathan Silverblood: unclear whether the discrepancy comes from the model or the market. On-chain use needs header introspection or a header-validating contract. — same
- BitcoinCashPodcast (Jeremy): prefers a two-way floating min-fee algorithm like ABLA over one-way ATH ratcheting (post #10). Asks whether 1-minute blocks would give more samples and more responsiveness (post #12). — same
- rnbrady: calls this an "endogenous" data source (Robert Sams 2014, Seigniorage Shares), as opposed to an exogenous oracle. — same
- BCA (post #14) on UTXOracle, which infers price from round-USD output amounts: not practical on-chain (about 1 MB tx per update) and sensitive to de-anchoring. — same
- BitcoinCashPodcast (post #15) suggested MUSD mints as an oracle-free price. BCA (post #16): "it depends on the oracle… you still depend on oracles underneath MUSD and PUSD". A Fun(d) equal-weight basket only dilutes a broken component to 1/3; it does not remove the dependency. — same

### Inferences
- **Corrected implementable formula** (my derivation from the cited definitions):
  - `hashes_per_block = difficulty * 4295032833` (or exactly `2^256/(target+1)`)
  - `GH_per_BCH = hashes_per_block / 1e9 / (subsidy + fees)`
  - `MWh_per_BCH = GH_per_BCH / asic_efficiency(t) / 3.6e9`
  - `USD_per_BCH = MWh_per_BCH * energy_price_USD_per_MWh`
- **Live sanity check (my computation)**, using Blockchair stats at 2026-12-07 22:21 UTC: height 980736, difficulty 5.457e11, subsidy 3.125, fees ≈ 0, market price $188.37 ([Blockchair API](https://api.blockchair.com/bitcoin-cash/stats)).
  - GH/BCH ≈ 7.5e11.
  - 2026 "Fit" curve: efficiency 105 GH/J (9.5 J/TH) → **1.98 MWh/BCH** → $198 at $100/MWh, or $535 using the raw PNRGINDEXM value of 269.88.
  - 2026 "Upper bound" curve (and, coincidentally, the 2024 curve): 149 GH/J (6.7 J/TH) → 1.39 MWh/BCH → $139 at $100/MWh, $376 at 269.88.
  - So the result is within about ±30% of market **only if a flat ~$100/MWh is assumed**. Plugging in the current energy index literally overshoots by 2–3x. **The energy-price input dominates the error.** The model is usable only as a wide band (about 0.5x–3x), good for catching gross feed failures such as a decimal-shift or a zero price, not for tight deviation checks.
- Because the efficiency curve is fitted to marginal (newest) rigs while the fleet average is older, the curve **overstates** fleet efficiency. That biases the implied price low, which a $/MWh constant implicitly compensates for. A robust implementation should calibrate its band against trailing realized prices instead of trusting absolute constants.

### Gaps
- No numeric fit statistics (R², MAPE, residual bands) were published. The charts are images I could not read.
- The BCH Bliss 2026 article content is unreviewed (image PDF).
- The Bitauth IDE gist contents were not fetched or inspected.

## Q2. How well does BCH difficulty track BCH/USD? Responsiveness of ASERT, BTC/BCH hash switching

### Takeaway
BCH difficulty tracks **BCH reward value relative to the SHA-256 hashprice set mostly by BTC**, not BCH/USD directly. The ASERT half-life is 2 days on mainnet (confirmed in BCHN source), so difficulty lags price by hours to days. I found no quantitative BCH-specific lead/lag study.

### Cited Findings
- BCHN mainnet `consensus.nASERTHalfLife = 2 * 24 * 60 * 60` (172800 s): "For every (nASERTHalfLife) seconds behind schedule the blockchain gets, difficulty is cut in half." Another network in the same file uses `60 * 60`, which is a test network, not mainnet. — [BCHN chainparams.cpp](https://gitlab.com/bitcoin-cash-node/bitcoin-cash-node/-/raw/master/src/chainparams.cpp)
- BCA says the model works for both BCH and BTC, charting both, and that "BCH would have it lower because current price is about 10% of last ATH". — [BCR 1426 raw](https://bitcoincashresearch.org/raw/1426)
- BCA's header-oracle design targets BTC first: "If price of BTC goes up between open & close, there will be more hashes generated". — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)
- Faster Blocks (CHIP-2025-03, 1-minute blocks) is in late-stage discussion. A forum participant writes "now that we will have faster blocks" (2026-11-20), and ParyonUSD published "Why We Support 1-Minute Blocks" (2026-10-22). — [BCR topic 1513](https://bitcoincashresearch.org/t/1513/last.json); [paryonusd.com](https://parityusd.com/)

### Inferences
- Since miners arbitrage BTC vs BCH, BCH difficulty ≈ (BCH reward in USD) / (SHA-256 hashprice in USD per hash). For implied BCHUSD to move with real BCHUSD, the hashprice/energy side must be stable. A BTC price shock moves the implied BCH price even if BCH/USD does not move relative to BTC.
- With a 2-day half-life, a sudden 20% BCH price drop takes roughly ln(1/0.8)/ln2 × 2 d ≈ 0.64 days of slow blocks to absorb, plus miner switching latency. An off-chain reference should therefore use a time-averaged difficulty (e.g., 1–3 day window) and tolerate intraday deviations of tens of percent.
- If 1-minute blocks activate, per-block subsidy and possibly the ASERT parameters change. The implementation must read `subsidy` per block from the node rather than hardcode it (see Q3/Q4).

### Gaps
- I did not fetch academic studies on hashrate–price causality ("price leads hashrate") or coin.dance BCH/BTC profitability data, so none are cited.
- Faster Blocks activation status (locked in for May 2027?) and its exact effect on the subsidy schedule and ASERT half-life are **UNVERIFIED**.

## Q3. Data needed to compute it live, and where to get it (BCHN RPC field names)

### Takeaway
Everything comes from BCHN JSON-RPC: `getblockheader` (bits, difficulty, chainwork, time, mediantime, height) and `getblockstats` (subsidy, totalfee, time, height, blockhash, all in BCH). `getblockchaininfo` gives the tip.

### Cited Findings
- `getblockheader "hash_or_height" ( verbose )` with verbose=true returns: `hash`, `confirmations`, `height`, `version`, `versionHex`, `merkleroot`, `time`, `mediantime`, `nonce`, `bits` (string e.g. "1d00ffff"), `difficulty` (numeric), `chainwork` (hex string, "Expected number of hashes required to produce the chain up to this block"), `nTx`, `previousblockhash`, `nextblockhash`, plus an optional `ablastate` {epsilon, beta, blocksize, blocksizelimit, nextblocksizelimit}. It accepts a hash **or height**. — [BCHN docs getblockheader](https://docs.bitcoincashnode.org/doc/json-rpc/getblockheader/)
- `getblockstats hash_or_height ( stats )`: "All amounts are in BCH." Fields include `subsidy` ("The block subsidy"), `totalfee` ("The fee total"), `height`, `time`, `mediantime`, `blockhash` ("to check for potential reorgs"), `avgfee`, feerate percentiles, `txs`, `total_size`, and more. "It won't work for some heights with pruning." You can request specific stats, e.g. `["subsidy","totalfee","time"]`. Docs reflect BCHN v29.2.1 / master. — [BCHN docs getblockstats](https://docs.bitcoincashnode.org/doc/json-rpc/getblockstats/)
- Subsidy rule (BCHN `validation.cpp`): `halvings = nHeight / nSubsidyHalvingInterval`, `nSubsidy = (50 COIN) >> halvings`. Mainnet `nSubsidyHalvingInterval = 210000`. — [BCHN validation.cpp](https://gitlab.com/bitcoin-cash-node/bitcoin-cash-node/-/raw/master/src/validation.cpp); [chainparams.cpp](https://gitlab.com/bitcoin-cash-node/bitcoin-cash-node/-/raw/master/src/chainparams.cpp)

### Inferences
- A minimal live loop: `getblockchaininfo` → tip height → for the last N blocks call `getblockheader(h)` (difficulty, time) and `getblockstats(h, ["subsidy","totalfee","blockhash"])` → compute the time-weighted implied price → compare with the GP oracle. Fees on BCH are negligible relative to the 3.125 BCH subsidy, so `totalfee` can be optional for a sanity band.
- Via Fulcrum/Electrum, raw 80-byte headers (from header subscription/notifications) give `bits` and `time`, and difficulty can be computed locally. Fees/subsidy are not in headers, so use the subsidy formula by height.

### Gaps
- Fulcrum's `blockchain.headers.subscribe` response format was not fetched from Fulcrum/Electrum Cash protocol docs: **UNVERIFIED** here.
- The BCHN `getblockchaininfo` field list was not fetched. It is assumed to include `blocks` and `difficulty` (**UNVERIFIED** from docs in this session).

## Q4. Current BCH block subsidy and next halving

### Takeaway
The subsidy is 3.125 BCH per block for heights 840,000–1,049,999. The next halving is at height **1,050,000**, about 69,264 blocks after the tip seen on 2026-12-07. At 10-minute blocks that is roughly 481 days, i.e. around early April 2028. Faster Blocks could change this.

### Cited Findings
- Halving interval 210,000 and subsidy `50 BCH >> (height / 210000)`. — [BCHN validation.cpp](https://gitlab.com/bitcoin-cash-node/bitcoin-cash-node/-/raw/master/src/validation.cpp)
- Tip height 980,736 at 2026-12-07 22:21:29 UTC; difficulty 545,713,032,514.9; hashrate_24h ≈ 4.40e18 H/s; market price $188.37. — [Blockchair BCH stats API](https://api.blockchair.com/bitcoin-cash/stats)

### Inferences
- 980,736 // 210,000 = 4 halvings → 50/16 = 3.125 BCH. The next halving is at 5 × 210,000 = 1,050,000. The ~481-day estimate assumes 10-minute blocks.
- Cross-check: difficulty × 2^32 / 600 s ≈ 3.9e18 H/s, consistent with Blockchair's 4.4e18 H/s (24h).

### Gaps
- Whether CHIP-2025-03 Faster Blocks is locked in for May 2027, and how it rescales subsidy per block and halving height, is **UNVERIFIED**. Reading `subsidy` from `getblockstats` avoids hardcoding.

## Q5. Other BCH-native price references (MUSD/Moria, ParyonUSD/PUSD, Cauldron, Fex, BCH Guru, H€, Stablehedge), production oracles, GP XO

### Takeaway
Every production BCH stablecoin/oracle I could verify ultimately uses **General Protocols' oracle (oracles.cash)**. ParyonUSD (formerly ParityUSD) is explicitly built on it. Moria's Delphi oracle relays it on-chain (Delphi v1 is retired, v2 is current). Their on-chain state is **not independent** of GP. The only roughly independent on-chain signals are DEX pool prices (Cauldron BCH/MUSD, BCH/PUSD), which are arbitrage-linked to CEX prices but manipulable when liquidity is thin, and the difficulty model.

### Cited Findings
- **ParyonUSD (PUSD)**, rebranded from ParityUSD: "ParyonUSD uses the USD/BCH price oracle operated by General Protocols."
  - The price is the median of Bitpay, Coinbase, and Kraken. Price Source Policy v1.1.0 (May 2026) added Kraken, raised the minimum source count, and requires low deviation.
  - GP commits to operate the oracle until **2027-04-15** (rolling).
  - The oracle publishes about every minute. The price contract accepts a heartbeat (every 10th message, about 10 min) or a move of ≥0.5%. Updates are permissionless.
  - Oracle pubkey prefix `02d09db0…fd2818`. The price contract is upgradable via a migration-key NFT. Min collateral ratio 110%. The design is based on Liquity V2.
  - "Not based on on-chain liquidity… not exposed to manipulation of thin on-chain liquidity."
  - Source: [ParyonUSD Price Oracle docs](https://paryonusd.com/docs/technical/price-oracle). PUSD token ID `2469acc5afa4b10cb5b5c04afb89c3a3ffd61c5da9c01e26d00951cae2a02544` — [parityusd.com](https://parityusd.com/)
- **Moria (MUSD)** v1: a borrowing/stablecoin protocol with 120% collateral ratio and market-driven interest rates. — [Moria docs](https://docs.moria.money/)
  - **Delphi v1 price oracle retired**: "every Delphi v1 UTXO now reports price = 0 and will stay that way… Migrate to Delphi v2." Delphi v1 token ID `d0d46f5cbd82188acede0d3e49c75700c19cb8331a30101f0bb6a260066ac972`.
  - The Delphi design exposes price in an NFT commitment readable by introspection, and supports a median of multiple oracles via `aggregated.cash`.
  - Source: [Moria docs search index (technical/delphi-v1, technical/deployment)](https://docs.moria.money/search/search_index.json)
- Moria **Basis Point Oracle** (redemption control): checks the MUSD price on Cauldron and the USD/BCH price. If 1 MUSD ≥ 0.99 USD it sets the floor of 99 bps. Otherwise it sets bps so that at least 1000 MUSD is redeemable. It targets updates every 10 min, charges a fee of 1000 sats per use, and has been active since May 2025. BP Oracle token ID `01711e39e7bf3b8ca0d9a6fc6ea32e340caa1d64dc7d1dc51fae20fd66755558`. — [Moria docs search index](https://docs.moria.money/search/search_index.json)
- Origin of the on-chain oracle contract (Riften Labs, 2024): it "fetches the price from oracles.cash and embeds it into a NFT commitment", used first on Cauldron dangerzone. `aggregated.cash` takes the median of 3 oracle contracts. Code: [gitlab.com/riftenlabs/moria/oracle-contract](https://gitlab.com/riftenlabs/moria/oracle-contract). — [BCR topic 1252 raw](https://bitcoincashresearch.org/raw/1252)
- In the same 2024 thread, MathieuG wrote "Currently the only production oracles on BCH ar[e]…". The blurb is truncated and the full post was not read. — [BCR search](https://bitcoincashresearch.org/search.json?q=oracle%20price%20order:latest)
- BCA: MUSD/PUSD-derived prices still "depend on the oracle", and mints may simply not happen. — [BCR 1426 JSON](https://bitcoincashresearch.org/t/1426.json)
- 2qx (2025): "Moria… hinges on a dollar price oracle, and a similar offering called ParityUSD". — [BCR search ParityUSD](https://bitcoincashresearch.org/search.json?q=ParityUSD)
- oracles.cash homepage title: "Oracle and Relay Monitoring Dashboard" (JS app, no content extracted). — [oracles.cash](https://oracles.cash/)

### Inferences
- **Independence ranking for a sanity band against a GP-fed oracle:**
  1. External CEX/aggregator APIs (outside scope).
  2. The difficulty/hashprice model: fully independent, but about 0.5–3x accuracy and a lag of hours to days.
  3. Cauldron AMM spot BCH/MUSD and BCH/PUSD pool ratios: on-chain and arbitrage-linked to CEX, so semi-independent of the GP signature. They depend on stablecoin peg health (which itself relies on GP) and are manipulable with thin liquidity.
  4. Moria Delphi v2 / ParyonUSD price-contract NFT commitments: **same GP data**. Useful only to detect relay staleness, not as an independent price.
- Delphi v1 now reports 0, so any consumer must filter out `price == 0`. This is a concrete hazard for anyone reading legacy oracle UTXOs.

### Gaps
- Delphi v2's token ID, data source and update cadence were not found in the Moria docs search index. **UNVERIFIED** (likely still a GP relay, but not confirmed).
- No data was gathered for Cauldron pool TVL/depth, Fex.cash, BCH Guru, Asgaya H€, or Paytaca Stablehedge oracle sources: **UNVERIFIED / not researched**.
- Whether GP's XO (xo.cash) includes oracles: **not checked**.
- I found no production BCH price oracle other than GP's (and on-chain relays of it) in the sources read. That is absence of evidence, not a confirmed negative.
