# Experimental Delphi Hedge (chipnet only)

This document describes an **experimental, unaudited, chipnet-only** hedge contract (`contracts/delphi_hedge.cash`) that reads prices directly from an on-chain Delphi v2 CashTokens NFT (`contracts/delphi_feed.cash`) instead of an off-chain oracle signature.

It is **disabled and refused on mainnet** at the config, WASM, HTTP API, CLI, and UI layers.

## Why a test token stands in on chipnet

Mainnet has a live Delphi v2 BCH/USD price token. Chipnet does not. `TestDelphiFeed` (`contracts/delphi_feed.cash`, 209 bytes) reproduces the exact 26-byte little-endian commitment layout observed on mainnet Delphi v2:

| Bytes | Type | Field | Meaning |
| --- | --- | --- | --- |
| `0..6` | uint48 LE | `priceTimestamp` | Unix seconds when the price was reported |
| `6..8` | uint16 LE | `feeWord` | Usage fee in 100-sat units (`feeSats = feeWord * 100`, e.g., `100` -> `10,000` sats) |
| `8..12` | uint32 LE | `sequence` | Strictly increasing update counter |
| `12..16` | uint32 LE | `priceCents` | BCH/USD price in cents (`0` = disabled sentinel) |
| `16..20` | 4 bytes | `reserved` | Default `18596` LE for parity with mainnet |
| `20..26` | uint48 LE | `medianTime` | Chain median time past when updated |

- `use()` is permissionless: anyone may spend and recreate the exact token, script, commitment, and fungible amount while paying at least `feeWord * 100` additional satoshis.
- `update(publisherSig, nextCommitment)` is restricted to `publisherPubkey`: advances `sequence`, enforces `priceCents > 0`, `priceTimestamp > 0`, `feeWord <= 500`, and allows sweeping accumulated fees down to `1,000` satoshis.

The publisher key lives only in the separate CLI command `optn-server delphi-feed`. The HTTP server holds no private key.

## Timing model ("the moment")

Because Bitcoin Cash Script cannot prove that a given on-chain UTXO represents the *newest* possible oracle update, `DelphiHedge` uses a two-phase maturity window with an outage fallback:

- **Liquidation (`price <= low || price >= high`):** settles immediately whenever `priceTimestamp >= startTimestamp` and `priceCents > 0`.
- **Primary maturity window (`M <= priceTimestamp <= M + 3600`):** settles immediately once the feed reaches maturity `M` and stays within one hour of it (covering mainnet Delphi's ~15-minute median and ~43.5-minute p99 update cadence).
- **Outage fallback (`priceTimestamp > M + 3600`):** if the feed stalls across the entire one-hour window, settlement unlocks once consensus median time past reaches `MTP > M + 21600` (6 hours, per BIP113 `IsFinalTx`), with `tx.time = M + 21600` and `sequence = 0xfffffffe`.

### Honest tradeoffs and limits

1. **Timing option inside the 1-hour window:** if one counterparty and all keepers stay offline during `[M, M + 3600]`, the other party can choose which Delphi update inside that hour settles the contract.
2. **Transient liquidations can be missed:** only the live Delphi UTXO can be spent. If price briefly crosses a liquidation bound and rebounds in a newer update before anyone broadcasts settlement, that liquidation opportunity is gone.
3. **Shared UTXO contention:** every settlement spends and recreates the single live Delphi UTXO. Independent payouts submitted in the same moment collide in the mempool and must re-read the new UTXO and retry.
4. **Post-maturity liquidation during an outage freeze:** if the feed stops across `[M, M + 3600]` and later reports a liquidation price (`price <= low || price >= high`) during `(M + 3600, M + 21600]`, the liquidation branch skips `tx.time` and settles immediately without waiting for the 6-hour fallback.

## Transaction layout and batching

Each input `i >= 1` pairs strictly with outputs `2 * i` and `2 * i + 1`:

| Position | Contents |
| --- | --- |
| `inputs[0]` | Live Delphi token UTXO (`use()`) |
| `outputs[0]` | Same Delphi token, script, and commitment with `+ feeWord * 100` sats |
| `outputs[1]` | Free: 0-sat `OP_RETURN "OPTD"` (server) or keeper change/rebate |
| `inputs[i]` (`i >= 1`) | `DelphiHedge` contract UTXO (must carry no token) |
| `outputs[2 * i]` | Short payout (plain BCH, exact `shortSats`) |
| `outputs[2 * i + 1]` | Long payout (plain BCH, exact `longSats`) |
| Extra inputs/outputs | Optional external fee top-up coins if `feeWord` increased |

This layout lets the server batch up to 20 ready `DelphiHedge` contracts into a single transaction sharing one `inputs[0]` spend (paying the Delphi fee once and avoiding intra-server contention). It coexists with `OptnOption` (same `2i`/`2i+1` output pairing for distinct input indices `i >= 1`), stays separated from `OptnOffer` (whose fills require `activeInputIndex` 0 or 1 and `outputs[0]` as an AnyHedge contract, conflicting with the feed's fixed `inputs[0] -> outputs[0]` slot), and stays separated from `TestTokenFaucet` at any shared output slot (since `TestTokenFaucet` preserves fungible tokens at `inputs[i] -> outputs[i]`, while `DelphiHedge` requires token-free contract inputs and payout outputs at `2i`/`2i+1`).

## Size and term

The size of a contract is counted in US cents, as the price is: `nominalUnits` 1,000 is 10 dollars. The page takes dollars. The term is counted from the time of the price that the contract starts with, which can be some minutes old, and the payout uses a price from after the end. So even a term of one minute lasts until the next price.

The wallet that opens a contract pays in for both sides. This is a test of the payout, not a way to find somebody for the other side.

## Fee model

Funding locks `payoutSats + 1332 (dust cushion) + feeWord * 100 + payoutMinerFee` satoshis in the contract UTXO. The chipnet server always writes the 0-sat `OP_RETURN "OPTD"` marker at `outputs[1]` with no keeper rebate address, so unused fee buffers, dust cushions, and miner cushions in single or batched server settlements go to miners as transaction fee (independent keepers may claim surplus via `outputs[1]` using `build_delphi_settlement_draft` / `delphiBuildSettlement`).

Because the HTTP server holds no wallet key, if the feed operator raises `feeWord` above the locked buffer (beyond remaining cushions), the server cannot attach external fee coins. Settling then requires an external keeper or user calling `build_delphi_settlement_draft` / `delphiBuildSettlement` with external fee coins (no UI form is wired for fee-topped settlement yet).

## Running on chipnet

1. Generate a throwaway chipnet feed key (mode 600, never commit or print) and fund it with a small amount of chipnet BCH.
2. Mint the chipnet stand-in token:
   `BCH_NETWORK=chipnet DELPHI_FEED_WIF_FILE=/path/to/key.json optn-server delphi-feed --init`
3. Run updates (from Chainlink BCH/USD):
   `BCH_NETWORK=chipnet DELPHI_FEED_WIF_FILE=/path/to/key.json DELPHI_TEST_FEED_CATEGORY=<cat> optn-server delphi-feed`
4. Start the chipnet server with `DELPHI_TEST_FEED_CATEGORY=<cat>` and `DELPHI_TEST_FEED_PUBKEY=<pubkey>`.
5. Open `#delphi` on the chipnet page. Mainnet refuses both environment variables and never shows the tab.

The chipnet demo starts the same way: `update.sh` turns the tab and the updater on together only when the feed key file and both public settings are present, from its environment or from `deploy/chipnet-demo/.env`. That file is read with the same comments, quotes and interpolation as Compose, except that an empty shell value still falls back to `.env`. It runs `optn-server delphi-feed` beside the server so the token stays fresh. If those settings are later missing, `update.sh` stops that updater. The HTTP server still holds no key. The site for the local network reads the same token and does not write it. Going back to a commit without that updater leaves both sites as they were, without the tab.
