# BCH/USD price basket sources for a self-hosted AnyHedge/PriceOracle (OPTN Hedge)

Research done from host `cypherpunkdeb`. All live calls ran between unix 1796682290 and 1796682510 (2026-12-07 22:24 to 22:28 UTC). The websearch tool was not used. Everything below comes from direct `curl` or webfetch calls to the official endpoints and docs listed. "Sample" values are exact copies of live responses.

## Q1. Which exchanges list BCH spot quoted in real USD with a free public REST ticker?

### Takeaway
Only **Coinbase, Kraken and Bitstamp** have real-USD BCH books with meaningful liquidity (about 2.8k to 12.6k BCH per 24h each). **Crypto.com BCH_USD** is a usable fourth source at about 477 BCH. **Bitfinex (`tBCHN:USD`), Gemini and Binance.US** are too thin to trust their last-trade price; at most, use their bid/ask midpoint. **OKX has no BCH-USD spot instrument.** Bitget lists only USDT and USDC pairs.

### Cited Findings
Live results, fetched with no API key:

| Venue | Endpoint (GET, no auth) | Field(s) to read | Live sample | 24h BCH vol (live) |
|---|---|---|---|---|
| Coinbase Exchange | `https://api.exchange.coinbase.com/products/BCH-USD/ticker` | `price` (last), `bid`, `ask`, `time` (ISO-8601) | price 187.74, bid 187.61, ask 187.74, time `2026-12-07T22:24:48.924874567Z` | `volume` 12,641.40 (also `/stats`: volume_30day 358,150) |
| Coinbase (consumer API) | `https://api.coinbase.com/v2/prices/BCH-USD/spot` | `data.amount` | 188.015 (no timestamp in response) | n/a |
| Kraken | `https://api.kraken.com/0/public/Ticker?pair=BCHUSD` | `result.BCHUSD.c[0]` last, `a[0]` ask, `b[0]` bid, `p[1]` 24h VWAP, `v[1]` 24h vol | c 187.75, a 187.76, b 187.70, vwap24h 184.716776 (no server timestamp in ticker) | `v[1]` 9,428.14 (3,570 trades) |
| Bitstamp | `https://www.bitstamp.net/api/v2/ticker/bchusd/` | `last`, `bid`, `ask`, `vwap`, `timestamp` (unix s) | last 188.33, bid 187.58, ask 187.73, timestamp 1796682291 | `volume` 2,775.54 |
| Crypto.com Exchange | `https://api.crypto.com/exchange/v1/public/get-tickers?instrument_name=BCH_USD` | `result.data[0].a` (latest trade, see Gaps), `b` bid, `k` ask, `t` ms | a 188.14, b 187.60, k 187.75, t 1796682294056 | `v` 476.90 BCH (`vv` $87,986.62) |
| Bitfinex | `https://api-pub.bitfinex.com/v2/tickers?symbols=tBCHN:USD` | array `[SYMBOL,BID,BID_SIZE,ASK,ASK_SIZE,DAILY_CHANGE,DAILY_CHANGE_REL,LAST,VOLUME,HIGH,LOW,...]` | `["tBCHN:USD",188.09,236.81,188.57,321.75,7.14,0.04004262,185.45,34.07,190,178.31,1605446396270]` | ~34 BCH |
| Gemini | `https://api.gemini.com/v1/pubticker/bchusd` | `last`, `bid`, `ask`, `volume.timestamp` (ms) | last 189.15, bid 186.84, ask 188.63, ts 1796682240000 | 15.27 BCH ($2,889) |
| Binance.US | `https://api.binance.us/api/v3/ticker/24hr?symbol=BCHUSD` | `lastPrice`, `bidPrice`, `askPrice`, `closeTime` | last 183.80 (stale, about 2% below market), bid 186.60, ask 188.70 | 1.14 BCH, **11 trades in 24h** |
| OKX | `https://www.okx.com/api/v5/market/ticker?instId=BCH-USD` | n/a | `{"code":"51001",...,"msg":"Instrument ID ... doesn't exist."}` | **no USD market** |
| Bitget | `https://api.bitget.com/api/v2/spot/market/tickers?symbol=BCHUSDT` / `BCHUSDC` | `data[0].lastPr`, `bidPr`, `askPr`, `ts` | USDT 188.1; USDC 188 | USDT 2,556.79; USDC 39.56 (no USD pair) |

Sources:
- Coinbase, Kraken, Bitstamp, Crypto.com, Bitfinex, Gemini, Binance.US, OKX and Bitget figures come from the live endpoint calls in the table, each at the URL shown.
- Bitfinex's only BCH spot pair is `BCHN:USD`. The pair list `https://api-pub.bitfinex.com/v2/conf/pub:list:pair:exchange` contains only `"BCHN:USD"`, and `tBCHUSD` and `tBCHN:USDT` returned nothing — [Bitfinex pair list](https://api-pub.bitfinex.com/v2/conf/pub:list:pair:exchange)
- Coinbase public REST limit: 10 req/s per IP, bursts up to 15; HTTP 429 when exceeded — [Coinbase Exchange rate limits](https://docs.cdp.coinbase.com/exchange/rest-api/rate-limits)
- Bitstamp limit: "all clients can make 400 requests per second... default limit threshold of 10,000 requests per 10 minutes"; error code 400.002 on breach — [Bitstamp API](https://www.bitstamp.net/api/)
- Bitfinex REST limit: "between 10 and 90 requests per minute, depending on the specific REST API endpoint"; offending IPs are blocked for 60 s — [Bitfinex requirements and limitations](https://docs.bitfinex.com/docs/requirements-and-limitations)
- Binance.com returns an `x-mbx-used-weight-1m` header (value 1 for one `ticker/price` call), which you can use to track your own budget — live response headers from `api.binance.com`.
- Kraken has a machine-readable outage and maintenance feed. `https://api.kraken.com/0/public/SystemStatus` returned `status: online` and listed maintenance on 2026-12-08 10:00 to 12:00 UTC (spot_rest) and 2026-12-10 10:00 to 11:00 UTC (order entry) — [Kraken SystemStatus](https://api.kraken.com/0/public/SystemStatus)

### Inferences
- Core real-USD basket: Coinbase, Kraken, Bitstamp (plus Crypto.com BCH_USD as a weaker fourth). Bitfinex, Gemini and Binance.US should be at most low-weight or mid-only inputs. Binance.US's last trade was about 2% off market with 11 trades per day, which makes it a manipulation and staleness risk.
- At one poll per 60 s (or even every 5 s), every venue above is far inside its documented public limits.
- For thin venues, use the **mid of bid/ask** rather than `last`. Reject a venue whose (ask − bid)/mid is too wide. Live Gemini spread was about 0.95% and Binance.US about 1.1%, versus about 0.07% on Coinbase and about 0.03% on Kraken.
- Kraken and Bitfinex tickers carry no server timestamp. Use the local fetch time, or the Kraken `/0/public/Trades` last-trade time (not checked here).

### Gaps
- Kraken, Gemini, OKX market-data and Crypto.com public rate limits were not confirmed from docs (pages were JS-rendered or did not match). UNVERIFIED.
- Crypto.com field meanings (`a` = latest trade, `k` = best ask, `b` = best bid) were inferred from values, not read from Crypto.com docs. UNVERIFIED.
- The Bitfinex v2 tickers field order was not re-read from docs this session. The live response has one extra trailing element (`1605446396270`) beyond the 10-field order above, so treat the index mapping as UNVERIFIED.
- Binance.com spot weight limits (e.g. 6000/min) and the weight of `ticker/24hr`: the docs grep did not confirm them. UNVERIFIED.

## Q2. Which stablecoin-quoted markets are worth including, and how to handle USDT→USD?

### Takeaway
Stablecoin books carry most BCH liquidity: Binance BCHUSDT 42k BCH, OKX 22.7k, Bybit 11.4k. Total real-USD volume is about 25k BCH. They are worth including, but only after converting with a live **USDT/USD rate taken from real-USD venues** (Kraken, Coinbase, Bitstamp). Add a de-peg guard and cap them so they cannot outvote the USD venues.

### Cited Findings
Live BCH stablecoin markets:
- **Binance** `https://api.binance.com/api/v3/ticker/24hr?symbol=BCHUSDT`: last 187.80, bid 187.70, ask 187.80, vol 42,015.09 BCH, 83,599 trades, closeTime 1796682295866 — [Binance](https://api.binance.com/api/v3/ticker/24hr?symbol=BCHUSDT)
- **Binance** BCHUSDC: last 187.70, vol 4,802.72 BCH — [Binance](https://api.binance.com/api/v3/ticker/24hr?symbol=BCHUSDC)
- **OKX** `https://www.okx.com/api/v5/market/ticker?instId=BCH-USDT`: `last` 187.85, bid 187.73, ask 187.78, `vol24h` 22,746.37 BCH, `ts` 1796682294366 — [OKX](https://www.okx.com/api/v5/market/ticker?instId=BCH-USDT)
- **Bybit** `https://api.bybit.com/v5/market/tickers?category=spot&symbol=BCHUSDT`: lastPrice 188.06, bid1 187.77, ask1 187.89, volume24h 11,352.99 BCH, **`usdIndexPrice` 187.721768**, time 1796682299991 — [Bybit](https://api.bybit.com/v5/market/tickers?category=spot&symbol=BCHUSDT)
- Bybit HTTP limit: 600 requests per 5-second window per IP; "403, access too frequent" when exceeded — [Bybit rate limit](https://bybit-exchange.github.io/docs/v5/rate-limit)
- **Bitget** BCHUSDT: lastPr 188.1, 2,556.79 BCH — [Bitget](https://api.bitget.com/api/v2/spot/market/tickers?symbol=BCHUSDT)
- **Crypto.com** BCH_USDT: 283.11 BCH — [Crypto.com](https://api.crypto.com/exchange/v1/public/get-tickers?instrument_name=BCH_USDT)

Live USDT/USD rates:
- Kraken `pair=USDTUSD`: `c` 0.99938, 24h vol 347.6M USDT — [Kraken](https://api.kraken.com/0/public/Ticker?pair=USDTUSD)
- Coinbase `USDT-USD`: 0.99939 — [Coinbase](https://api.exchange.coinbase.com/products/USDT-USD/ticker)
- Bitstamp `usdtusd`: last 0.99936, **24h low 0.98542** — [Bitstamp](https://www.bitstamp.net/api/v2/ticker/usdtusd/)
- CoinGecko tether: 0.999539 — [CoinGecko](https://api.coingecko.com/api/v3/simple/price?ids=tether&vs_currencies=usd&include_last_updated_at=true)

Other sources:
- Chainlink's quality-feed guide has a section titled "Stablecoin-specific considerations", so Chainlink treats stablecoin pricing as a distinct risk class — [Chainlink: Selecting Quality Data Feeds](https://docs.chain.link/data-feeds/selecting-data-feeds)
- GP's price source policy builds composite prices from pairs (e.g. USD/BTC × BTC/BCH) and drops a source whose direct and composite prices disagree beyond a set percentage. That is the same pattern as USDT→USD conversion with a consistency check — [GP price source policy v1.1.0](https://generalprotocols.com/price-source-policy)

### Inferences
- Converting at a hard-coded 1.0 would have mispriced by about 0.06% at fetch time, and by about 1.5% at Bitstamp's 24h low. Always multiply BCH/USDT by the **median of Kraken, Coinbase and Bitstamp USDT/USD**.
- Suggested de-peg guard: if USDT/USD falls outside a band (e.g. ±1% from 1.0), or the three venues disagree by more than about 0.3%, drop **all** USDT-quoted inputs for that tick. This is a design suggestion, not a sourced threshold.
- Treat each stablecoin as its own source group. A USDT de-peg hits Binance, OKX and Bybit at once, so they are **correlated**. Cap the stablecoin group at, for example, one "vote" (its own median), or require that the final median does not depend only on stablecoin venues.
- Bybit's `usdIndexPrice` is Bybit's own USD index. It may be a useful cross-check, but its method is unknown (see Gaps).

### Gaps
- Bybit's `usdIndexPrice` methodology. UNVERIFIED.
- No sourced industry threshold for USDT de-peg cut-offs was found within budget.

## Q3. Chainlink BCH/USD: networks, addresses, heartbeat/deviation, off-chain read, and can its signatures be verified on BCH?

### Takeaway
Chainlink BCH/USD Data Feeds exist on **BNB Chain** (900 s heartbeat / 0.3% deviation, the most useful), **Polygon** and **OP Mainnet** (86400 s / 0.5%). **No BCH/USD feed was found on Ethereum mainnet.** Arbitrum lists only a Data Streams product (no proxy). Reading `latestRoundData()` (selector `0xfeaf968c`) through a public JSON-RPC `eth_call` works and was confirmed live. The OCR reports cannot be verified with `OP_CHECKDATASIG`, which only verifies over SHA-256 of the message. Chainlink is therefore usable only as an off-chain **input** to our median, never as something a BCH contract can check.

### Cited Findings
Feed metadata comes from Chainlink's feed directory JSON (`https://reference-data-directory.vercel.app/feeds-<network>.json`, filtered on name starting "BCH"):

| Network | Name | Proxy (read this) | Aggregator | Heartbeat | Deviation | Decimals |
|---|---|---|---|---|---|---|
| BNB Chain (`bsc-mainnet`) | BCH / USD | `0x43d80f616DAf0b0B42a928EeD32147dC59027D41` | `0xdE1eDd2d23B5F654d0065d670bb7429d910206F5` | 900 s | 0.3% | 8 |
| BNB Chain (`bsc-mainnet`) | BCH / USD (18-dec variant) | `0x222A1317cF61ABfA7A8b07DD2539672addEC5C2b` | `0xcff3236AF9e56e0AD26469911BdAd5DC116dc999` | 900 s | 0.3% | 18 |
| Polygon (`matic-mainnet`) | BCH / USD | `0x327d9822e9932996f55b39F557AEC838313da8b7` | `0xD76bF1dd66cE111d0BE71A6134cb18d66975a429` | 86400 s | 0.5% | 8 |
| OP Mainnet (`ethereum-mainnet-optimism-1`) | BCH / USD | `0x33E047119359161288bcB143e0C15467C7151d4c` | `0xd3A27816D8719E00eAa1917C3863A7B382ccB0c1` | 86400 s | 0.5% | 8 |
| BNB Chain | BCH / BNB | `0x2a548935a323Bb7329a5E3F1667B979f16Bc890b` | — | 86400 s | 0.5% | 18 |
| Arbitrum | `BCH/USD-RefPrice-DS-Premium-Global-003` (Data Streams, `proxyAddress: null`) | — | `0x534a7FF707Bc862cAB0Dda546F1B817Be5235b66` | null | 0 | 18 |

All four feeds are tagged `feedCategory: "low"` (low market-risk). Directory sources: [BSC directory](https://reference-data-directory.vercel.app/feeds-bsc-mainnet.json), [Polygon directory](https://reference-data-directory.vercel.app/feeds-matic-mainnet.json), [Optimism directory](https://reference-data-directory.vercel.app/feeds-ethereum-mainnet-optimism-1.json), [Arbitrum directory](https://reference-data-directory.vercel.app/feeds-ethereum-mainnet-arbitrum-1.json).

Directories checked with **no BCH feed**: `feeds-mainnet` (Ethereum), base, avalanche, xdai (Gnosis), polygon-zkevm, fantom, linea, scroll, zksync, solana — [Ethereum directory](https://reference-data-directory.vercel.app/feeds-mainnet.json)

Live reads:
- **BSC**: `eth_call {to: 0x43d80f61..., data: "0xfeaf968c"}` via `https://bsc-dataseed.binance.org` returned answer **187.93477076** (answer/1e8), updatedAt 1796682230 (107 s old at read time), roundId 73786976294838330750 (phase-encoded). `decimals()` (selector `0x313ce567`) returned 8.
- **Polygon**: `polygon-rpc.com` refused ("API key disabled, tenant disabled"). `https://polygon-bor-rpc.publicnode.com` returned answer **187.63776**, updatedAt 1796681729 (609 s old).

Chainlink docs:
- The return tuple is `(uint80 roundId, int256 answer, uint256 startedAt, uint256 updatedAt, uint80 answeredInRound)`; `answeredInRound` is "Deprecated" — [Data Feeds API reference](https://docs.chain.link/data-feeds/api-reference)
- On update rules: "Aggregators receive updates from the oracle network only when the Deviation Threshold or Heartbeat Threshold triggers an update... The first condition that is met triggers an update" — [Chainlink decentralized data model](https://docs.chain.link/architecture-overview/architecture-decentralized-model)
- On OCR: "each node reports its data observation and signs it... The report... is signed by a quorum of oracles and contains all oracles' observations"; "The aggregator verifies that a quorum of nodes signed the report and exposes the median value" — [Chainlink OCR](https://docs.chain.link/architecture-overview/off-chain-reporting)
- Developers "are solely responsible for instituting the requisite risk mitigation processes including... data quality checks, circuit breakers, and appropriate contingency logic" — [Chainlink developer responsibilities](https://docs.chain.link/data-feeds/developer-responsibilities)

BCH-side signature check:
- `OP_CHECKDATASIG` checks `<sig>` "with respect to the raw single-SHA256 hash of `<msg>` and `<pubKey>` using the secp256k1 elliptic curve" — [OP_CHECKDATASIG spec](https://upgradespecs.bitcoincashnode.org/op_checkdatasig/)

### Inferences
- BSC 0.3%/900 s is the only BCH feed with near-real-time freshness. For a 60 s oracle, a Chainlink value with `now − updatedAt > 900 s + margin` must be treated as stale.
- Within a heartbeat, a Chainlink answer can lag by up to the deviation threshold (0.3% BSC, 0.5% others). It is a **sanity anchor and outvote guard, not a precise 60 s tick**. Polygon and Optimism (24 h heartbeat) are close to useless as fresh inputs; use them only as wide-band sanity checks.
- Chainlink nodes themselves aggregate centralized-exchange data (`attributeType: cex_price`), so the feed is **partly correlated** with the exchange inputs. It still adds independent operators and their own outlier handling.
- Off-chain read recipe: POST `{"jsonrpc":"2.0","id":1,"method":"eth_call","params":[{"to":"<proxy>","data":"0xfeaf968c"},"latest"]}` to a public BSC RPC. Decode 5 × 32-byte words: word[1] is the signed answer, word[3] is updatedAt. Divide by 10^decimals. Use several RPC providers, because public RPCs can be disabled (Polygon example above).
- On-chain verification: OCR (EVM) report signatures are over Keccak-based digests and require a quorum of signers from the on-chain config. `OP_CHECKDATASIG` can only verify single-SHA256 digests, so it cannot verify Chainlink reports, and neither can AnyHedge v0.12. **Update 2026-12-22:** a contract can still do it with big integer arithmetic. Riften Labs' Delphi v3 computes Keccak-256 and secp256k1 ECDSA in CashScript and checks 6 of 16 pinned Chainlink signers ([Coinspect audit](https://www.coinspect.com/doc/Coinspect%20-%20Smart%20Contract%20Audit%20-%20Riften%20Labs%20-%20Moria%20v2%20-%20v261211.pdf)). See `MATCHING_ENGINE_PLAN.md` §6.4.

### Gaps
- The exact OCR2 EVM signing digest (believed to be secp256k1 ECDSA over `keccak256(keccak256(report) ‖ reportContext)`) could not be confirmed from source. libocr `evmutil/offchain_keyring.go` and chainlink `ocr2key/evm_keyring.go` both returned 404 at the paths tried. Treat the exact digest as UNVERIFIED. The conclusion "not verifiable via OP_CHECKDATASIG" holds whatever the exact Keccak construction, because CHECKDATASIG forces SHA-256.
- `reference-data-directory.vercel.app` is the JSON source behind Chainlink's docs feed tables (not independently confirmed as official in this session). Cross-check addresses on `data.chain.link` before production. The data.chain.link UI was not fetched.
- Whether the BSC 18-decimal variant duplicates the 8-decimal feed or is a separate DON is UNVERIFIED.
- Chainlink Data Streams (Arbitrum DS entry) access terms were not checked. Assumed to need credentials. UNVERIFIED.

## Q4. Pyth BCH/USD: feed ID, endpoint, fields, confidence and staleness guidance

### Takeaway
Pyth's BCH/USD feed ID is `3dd2b63686a450ec7290df3a1e0b583c0481f651351edfa7636f39aed55cf8a3`. **As of Dec 2026, Hermes price endpoints need an API key.** The public `hermes.pyth.network/v2/updates/price/latest` returned HTTP 401 `unauthorized`. The documented endpoint is `https://pyth.dourolabs.app/hermes/v2/updates/price/latest` with `Authorization: Bearer <API_KEY>`, and a key comes free with a Pyth Terminal account.

### Cited Findings
- The feed search (no key needed) `https://hermes.pyth.network/v2/price_feeds?query=BCH&asset_type=crypto` returned id `3dd2b63686a450ec7290df3a1e0b583c0481f651351edfa7636f39aed55cf8a3`, symbol `Crypto.BCH/USD`, description "BITCOIN CASH / US DOLLAR", `min_channel: fixed_rate@200ms`, schedule 24/7 — [Hermes price_feeds](https://hermes.pyth.network/v2/price_feeds?query=BCH&asset_type=crypto)
- `GET https://hermes.pyth.network/v2/updates/price/latest?ids[]=<id>&parsed=true` returned **HTTP 401, body `unauthorized`** (Cloudflare, 2026-12-07 22:26 UTC). The legacy `/api/latest_price_feeds` also returned `unauthorized` (live calls).
- The docs show `get https://pyth.dourolabs.app/hermes /v2/updates/price/latest`, "An API key, in an Authorization: Bearer <API_KEY> header. Access tokens are not accepted. Use these endpoints for existing Hermes integrations. For new integrations, use the Pyth Price Feeds endpoints." — [Pyth Hermes latest price updates](https://docs.pyth.network/api-reference/hermes/latest-price-updates)
- Response fields (per those docs): `price` (string), `conf`, `expo` ("Exponent used to scale both price and conf"), `publish_time` (Unix seconds), plus `prev_publish_time`, `proof_available_time`, `slot` and an `ema_price` object — [Pyth Hermes latest price updates](https://docs.pyth.network/api-reference/hermes/latest-price-updates)
- API key: "Sign up for a free Pyth Terminal account... click on the View your API key button" — [Pyth acquire API key](https://docs.pyth.network/pro/acquire-api-key)
- Aggregation: "The aggregate price is the median of all publisher prices when at least min_pub publishers have contributed... If fewer than min_pub... no new aggregate is produced." Confidence = `max(price − p25, p75 − price)` over the interquartile range of all publisher quotes — [Pyth understanding price data](https://docs.pyth.network/pro/understanding-price-data)
- Staleness and confidence:
  - "Pyth Pro does not guarantee a current price for a product... Integrators should be careful to avoid accidentally using a stale price"
  - SDKs use `getPriceNoOlderThan()` with a configurable max age
  - When confidence is wide: use the EMA price, or "Pause new activity that depends on the asset's price when confidence / price exceeds a threshold"
  - Source: [Pyth best practices](https://docs.pyth.network/price-feeds/core/best-practices)
- Fixed-point: "Multiply the integer price or confidence by 10^exponent" — [Pyth best practices](https://docs.pyth.network/price-feeds/core/best-practices)

### Inferences
- Pyth is the most independent non-exchange input. Its publishers include market makers and exchanges, aggregated by median with IQR confidence. It needs an API key and secret management in the StartOS package.
- Suggested rules: reject Pyth if `now − publish_time > 60–120 s`, or if `conf/price` exceeds about 0.5–1%. These are design suggestions; Pyth does not publish a number.
- Pyth's own median + min_pub + IQR scheme is a good template for our aggregator (see Q6).

### Gaps
- A live Pyth BCH price sample could not be fetched (401 on public Hermes; the benchmarks endpoint returned a non-JSON error). No API key was used.
- Pyth free-tier rate limits: the Rate Limits page (`docs.pyth.network/pro/rate-limits`) rendered without its content. UNVERIFIED.
- The BCH feed's `min_pub` and publisher count are UNVERIFIED.

## Q5. RedStone / API3 / DIA / CoinGecko / CoinMarketCap / CryptoCompare (CCData) / CoinPaprika

### Takeaway
Free with no key and working live: **DIA, CoinGecko, CoinPaprika**. These are aggregators of the same exchanges, so they are mostly **duplicates** and fit best as sanity bounds rather than votes. **CryptoCompare/CCData and CoinMarketCap now require API keys.** RedStone hosts did not resolve (DNS failure) from this machine. API3 was not verifiable.

### Cited Findings
- **DIA** `https://api.diadata.org/v1/assetQuotation/BitcoinCash/0x0000000000000000000000000000000000000000` returned Price 188.10978775649647, Time `2026-12-07T22:23:57Z`, VolumeYesterdayUSD 14,063,916.73, plus a `Signature` field (EVM-style 65-byte hex) — [DIA](https://api.diadata.org/v1/assetQuotation/BitcoinCash/0x0000000000000000000000000000000000000000). The `https://api.diadata.org/v1/quotation/BCH` alias returned the same price without the signature — [DIA](https://api.diadata.org/v1/quotation/BCH)
- **CoinGecko** (free, no key) `https://api.coingecko.com/api/v3/simple/price?ids=bitcoin-cash&vs_currencies=usd&include_24hr_vol=true&include_last_updated_at=true` returned usd 188.03, `last_updated_at` 1796682287, 24h vol $134.2M — [CoinGecko](https://api.coingecko.com/api/v3/simple/price?ids=bitcoin-cash&vs_currencies=usd&include_24hr_vol=true&include_last_updated_at=true)
- **CoinPaprika** `https://api.coinpaprika.com/v1/tickers/bch-bitcoin-cash` returned price 188.29895, last_updated `2026-12-07T22:24:05Z`, vol $110.1M — [CoinPaprika](https://api.coinpaprika.com/v1/tickers/bch-bitcoin-cash)
- **CryptoCompare/CCData**: both `min-api.cryptocompare.com/data/price?fsym=BCH&tsyms=USD` and `data-api.cryptocompare.com/index/cc/v1/latest/tick?market=cadli&instruments=BCH-USD` returned 401 "API key required, please refer to the documentation at https://developers.coindesk.com/" — [CryptoCompare](https://min-api.cryptocompare.com/data/price?fsym=BCH&tsyms=USD)
- **CoinMarketCap**: `pro-api.coinmarketcap.com/v2/cryptocurrency/quotes/latest?symbol=BCH` returned error 1002 "API key missing." — [CMC](https://pro-api.coinmarketcap.com/v2/cryptocurrency/quotes/latest?symbol=BCH)
- **RedStone**: `getent hosts api.redstone.finance oracle-gateway-1.a.redstone.finance` failed (DNS). curl to `oracle-gateway-1/2.a.redstone.finance/data-packages/latest/redstone-primary-prod` failed with no HTTP code (live).
- **API3**: `https://market.api3.org/api/feeds` returned an HTML SPA shell, not JSON (live).

### Inferences
- CoinGecko, CoinPaprika and DIA give second-level timestamps that update about every 30–90 s. As median votes they mostly restate Coinbase, Kraken and Binance. Better use: an "envelope" check, i.e. reject the final median if it differs from the CoinGecko or DIA price by more than about 2–3%.
- DIA's response is signed, but with an EVM-style signature, so the same CHECKDATASIG limits as Chainlink apply (inference from the format).
- A CCData CADLI index or CMC key could add a methodology-documented index, at the cost of a key dependency.

### Gaps
- RedStone BCH availability, endpoint and aggregation method: UNVERIFIED (DNS failure here; docs not reached).
- API3 BCH/USD dAPI existence and address: UNVERIFIED.
- DIA aggregation methodology for BCH: not fetched. UNVERIFIED.
- CoinGecko free-tier rate limit: not fetched. UNVERIFIED.

## Q6. Aggregation best practice: median vs. VWAP, quorum, outliers, staleness, outages

### Takeaway
Every serious reference here (GP's own BCH oracle, Chainlink OCR, Pyth) uses a **median across independent sources with a minimum-source quorum, and refuses to publish rather than publish a bad price**. GP adds a per-source consistency check, a recency check, a "wide reasonable change" circuit breaker, and linear interpolation to fill gaps after an outage.

### Cited Findings
- **GP policy (BCH-specific):**
  - Drop a source whose direct and composite prices disagree "within some percent divergence"
  - "If the number of available sources is less than the required minimum per oracle, then do not publish a price"
  - "Take the median of the list of results from each available source, additionally requiring low deviation between the middle prices in the case of an even-sized set"
  - Source: [GP price source policy v1.1.0](https://generalprotocols.com/price-source-policy)
- **GP oracle checks:**
  - "Recency of source price: ... ensures that current price is recent before publishing or else tries again after a delay"
  - "Reasonability of price changes: ... checks that the next price from the source is within a wide, reasonable change threshold before publishing... the oracle delays publication"
  - "Completeness of message schedule: ... linearly interpolate prices between the last price message and the current price"
  - Source: [GP price oracle policy v1.0.1](https://generalprotocols.com/price-oracle-policy/)
- **PriceOracle spec, after an outage:** roll forward from the last published message. Use historical data if available, "otherwise... create a set of price messages with a linear transition from the last known price to the current price"; the oracle must produce at least one message per attestation period — [local spec](vendor/priceoracle-specification/README.md)
- **Pyth:** median of publisher prices only when ≥ `min_pub` contribute, otherwise no new aggregate; confidence from the interquartile range — [Pyth understanding price data](https://docs.pyth.network/pro/understanding-price-data)
- **Chainlink:** OCR median of signed node observations with a quorum. Feeds update on deviation (0.3–0.5% for BCH) or heartbeat. Consumers must add "circuit breakers" — [Chainlink OCR](https://docs.chain.link/architecture-overview/off-chain-reporting); [developer responsibilities](https://docs.chain.link/data-feeds/developer-responsibilities)
- **Live dispersion at 22:24 UTC** (from Q1–Q5 sample values): good venues sat within about 0.4% (Coinbase 187.74, Kraken 187.75, Bitstamp 188.33, Crypto.com 188.14, Binance 187.80, OKX 187.85, Bybit 188.06, Chainlink BSC 187.93, CoinGecko 188.03, DIA 188.11). Binance.US was the outlier at 183.80, about 2.2% low.

### Inferences
Recommended design, which synthesizes the sources above. The numeric thresholds are proposals, not sourced standards:
1. **Per-source price:** use the mid of bid/ask where available, rejecting the source if (ask − bid)/mid > 0.5%. Fall back to last trade only on deep venues (Coinbase, Kraken, Bitstamp, Binance).
2. **Staleness:** drop a source whose venue timestamp is more than 30–60 s old (use fetch time where the venue gives none). Drop Chainlink BSC if `updatedAt` is older than 900 s + 60 s, and Pyth if `publish_time` is older than 60 s.
3. **Stablecoin conversion:** multiply by the median USDT/USD (Q2). Cap correlated groups, i.e. take one median per group: real-USD exchanges, USDT exchanges, oracle networks.
4. **Outlier rejection:** compute a preliminary median, then drop inputs more than about 1% from it (or more than k·MAD). Re-take the median. This matches GP's "low deviation between middle prices" idea.
5. **Quorum:** publish only if ≥ 3 independent inputs survive, including ≥ 2 real-USD exchanges (GP-style "required minimum"). Otherwise skip this tick, then fill the gap by interpolation per the spec.
6. **Circuit breaker:** if the new median moves more than X% (e.g. 10–15%) from the last signed price within 60 s, delay and retry, like GP's "wide, reasonable change threshold". Do not sign a flash-crash print unless several groups confirm it.
7. **Median vs. VWAP:** a plain or group median resists one manipulated venue. Volume-weighting concentrates power in Binance USDT, which makes the USDT peg a single point of failure. Prefer median, optionally weighting groups.
8. **Outage awareness:** poll Kraken `SystemStatus` and treat a venue as out during announced maintenance.

### Gaps
- No academic paper or published numeric outlier threshold from Chainlink or Pyth (e.g. "drop if > x%") was found within the tool budget. The numeric thresholds above are proposals.
- GP's numeric values (minimum source count, divergence %, change threshold) are not published in the policies.

## Q7. How General Protocols' BCH/USD oracle (oracles.cash) computes its price

### Takeaway
GP's USD/BCH oracle `02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818` is still live. It signs one message per **60 s** at scaling **100** (cents). Its source policy v1.1.0 (2026-05-19) takes the **median of Bitpay, Coinbase-mid and Kraken-mid**, using direct and composite pairs with a divergence check and a minimum-source rule.

### Cited Findings
Metadata decoded from `https://oracles.generalprotocols.com/api/v1/oracleMetadata?publicKey=02d09db0...` (message layout: timestamp u32, seq u32, metadata type i32, content):

| Type | Field | Value |
|---|---|---|
| −1 | OPERATOR_NAME | General Protocols |
| −2 | OPERATOR_WEBSITE | https://generalprotocols.com/price-oracle-policy/ |
| −3 | RELAY_SERVER | https://oracles.generalprotocols.com/ |
| −4 | STARTING_TIMESTAMP | 1680523200 |
| −5 | ENDING_TIMESTAMP | 1839412800 (published at seq 1873027) |
| −6 | ATTESTATION_SCALING | 100 |
| −7 | ATTESTATION_PERIOD | 60000 ms |
| −8 | OPERATOR_HASH | 12eed4ee…8f5c |
| −51 | SOURCE_NAME | General Protocols |
| −52 | SOURCE_WEBSITE | https://generalprotocols.com/price-source-policy |
| −53 / −54 | Numerator | US Dollar / USD |
| −55 | SOURCE_HASH | fcd3a76f…b8b699 (matches policy v1.1.0) |
| −56 / −57 | Denominator | Bitcoin Cash / BCH |

Source: [GP oracle metadata](https://oracles.generalprotocols.com/api/v1/oracleMetadata?publicKey=02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818)

- **Latest message:** `1f32176bf2e71d00d5e71d006d490000` decodes to timestamp 1796682271, message seq 1959922, data seq 1959893, price **18797**, i.e. $187.97. That matches exchanges at the same moment — [GP oracleMessages](https://oracles.generalprotocols.com/api/v1/oracleMessages?publicKey=02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818&count=1)
- **Oracle list:** `/api/v1/oracles` shows about 1.96M messages per oracle and current prices for all GP feeds — [GP oracles](https://oracles.generalprotocols.com/api/v1/oracles)
- **Data sources (policy v1.1.0):**
  - "sources that are based on global markets with a tendency toward US markets in the case of market divergence. They also tend toward BCH sale price rather than midmarket price. — Bitpay general rate — Coinbase midmarket rate — Kraken midmarket rate"
  - v1.1.0 changelog: "More robust processing through use of composite prices"; "use of median instead of reference source". v1.0.0 (2023-04-08) used a reference source.
  - Source: [GP price source policy](https://generalprotocols.com/price-source-policy)
- **Public keys:** the oracle policy lists GP keys for USD/BCH (above), BTC/BCH `0245a107…`, CNY/BCH `030654b9…`, DOGE/BCH `02461db2…`, ETH/BCH `038ab22e…`, INR/BCH `02e82ad8…`, XAU/BCH `021f8338…`, XAG/BCH `02712c34…`, USD/BTC `02664276…`, USD/ETH `0307c919…` — [GP price oracle policy](https://generalprotocols.com/price-oracle-policy/)
- **Spec facts:**
  - Price message = 4 × 4-byte little-endian signed ints (timestamp, message seq, data seq, price)
  - Unique and monotonic sequences starting at 1
  - Recommended host isolation of the signing key
  - Request-Reply over ZeroMQ port 7083, broadcast 7084, relay 7085; REST `/api/v1/oracleMessages`
  - Source: [local priceoracle-specification README](vendor/priceoracle-specification/README.md)
- **Spec metadata types for sources:** −51 to −57 (SOURCE_NAME, WEBSITE, units, SOURCE_HASH) allow publishing our basket policy hash — [local spec](vendor/priceoracle-specification/README.md)

### Inferences
- GP's ENDING_TIMESTAMP 1839412800 is about 2028-04-15 UTC (computed), so GP plans to keep the feed running past 2026. The OPTN Hedge oracle can run alongside it. Its live price is a useful **external sanity check** (and a possible basket input) for our own signer.
- To match GP behaviour and keep settlement disputes small, the OPTN basket should lean toward the same US real-USD core (Coinbase and Kraken mid), add Bitstamp, and add the stablecoin and oracle-network groups as additional votes.
- Publish our own source policy, put its SHA-256 in metadata −55 and the operator policy hash in −8, like GP does.

### Gaps
- The local `priceoracle-library` contains no aggregation or source code (grep found no median or exchange logic). GP's price-source implementation is not open in the vendored code.
- Bitpay rate endpoint (e.g. `bitpay.com/api/rates/bch/usd`): not tested this session. UNVERIFIED.
- GP's minimum source count and divergence percentages are not published.
