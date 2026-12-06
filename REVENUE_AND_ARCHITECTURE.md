# OPTN Hedge — BCH Bull Revenue Analysis, Archive Notes & Launch Architecture

> **Prepared for:** OPTN Lab  
> **Snapshot Date:** December 6, 2026  
> **BCH Bull Cutoff:** New contracts close **Monday, December 14, 2026 (UTC)** — disabled at **00:00 UTC on Tuesday, December 15, 2026**.

---

## 1. BCH Bull Retirement Status & What Stays Open

Per General Protocols' official retirement FAQ (`https://www.bchbull.com/retirement-faq`):

1. **New contract cutoff:** Monday, **December 14, 2026 (UTC)** is the final day to open new contracts on BCH Bull (`app.bchbull.com`). Starting **00:00 UTC on Tuesday, December 15, 2026**, new contract creation stops.
2. **Existing contracts:** All previously opened contracts remain locked on-chain and settle normally according to their original terms (including early settlement via mutual redemption if enabled at creation). `app.bchbull.com` will remain online until every active contract has settled.
3. **Strategic pivot:** General Protocols is winding down BCH Bull after four years to focus on **XO** (`xo.cash`) and the XO Wallet.
4. **Protocol open-source commitment:** **AnyHedge** (smart contracts, SDK library, whitepaper) and **PriceOracle** (specification, signing/parsing library, HTTP client) remain open source and free for anyone to build on.

---

## 2. How BCH Bull Actually Generates Revenue (No Frontend Dev Fee!)

By inspecting the live `app.bchbull.com` frontend bundle, General Protocols' live APIs (`liquidity.anyhedge.com`, `premiums.anyhedge.com`), and `@generalprotocols/anyhedge`, **BCH Bull does NOT take a separate frontend/developer fee**. Instead, revenue flows through four mechanisms across General Protocols' stack:

### Stream 1 — Settlement Service Fee (`api.anyhedge.com`)
- **What it does:** Monitors active AnyHedge contracts, polls the oracle feed, and automatically submits the maturation/liquidation transaction on-chain when triggered.
- **How it is quoted & paid:**
  - Quoted via `POST https://api.anyhedge.com/api/v2/estimateFee` (via `anyHedgeManager.estimateServiceFee(contractCreationParameters)`).
  - When a contract is registered via `POST /api/v2/registerContract`, the Settlement Service appends a fee entry (`name: "Settlement Service Fee"`) to `contractData.fees`, which is paid **directly as an extra on-chain output** in the collaborative funding transaction.
- **Observed live fee rates** (from `docs/archive/live-snapshots/currentPremiumsV2.json`, `takerHedge` 1x/2x sample):
  | Duration | `settlementServiceFee` |
  |---|---:|
  | 2 hours (`7200s`) | **0.04%** |
  | 1 day (`86400s`) | **0.11%** |
  | 3 days (`259200s`) | **0.18%** |
  | 7 days (`604800s`) | **0.26%** |
  | 14 days (`1209600s`) | **0.36%** |
  | 30 days (`2592000s`) | **0.50%** |
  | 60 days (`5184000s`) | **0.67%** |
  | 90 days (`7776000s`) | **0.80%** |
  | 120 days (`10368000s`) | **0.91%** |
  | 180 days (`15552000s`) | **1.08%** |
  *(Leveraged `takerShort` / `takerLong` entries scale with position sizing; e.g. observed `0.04%–0.68%+` depending on leverage and duration.)*

### Stream 2 — Liquidity Provider (LP) Premium & Market-Making Spread (`liquidity.anyhedge.com`)
- **What it does:** General Protocols runs a capitalized Liquidity Provider bot that takes the **counter-side** of every user contract on BCH Bull, then hedges its net BCH exposure externally.
- **How it is quoted & paid:**
  - Quoted via `POST https://liquidity.anyhedge.com/api/v2/proposeContract` (returning `liquidityProviderFeeInSatoshis` and `renegotiateAfterTimestamp`).
  - **Positive ("Red") Premium:** User pays `liquidityProviderFeeInSatoshis` into the funding transaction, reducing user net entry or increasing user input (`takerInputSatoshis`). Observed live examples in `currentPremiumsV2.json`: `+0.58%` (USD 2h hedge), `+1.85%` to `+3.05%` (USD 2x long).
  - **Negative ("Green") Premium:** When LP inventory is skewed the other way, `liquidityProviderFeeInSatoshis < 0`; the LP contributes extra BCH so the user receives an instant rebate directly to their payout address at funding time (observed down to `-1.12%` on long-duration EUR/BTC hedges).
- **Primary business revenue:** The LP captures net positive premiums plus spread between BCH Bull LP quotes and external hedging venues.

### Stream 3 — Early Settlement Mutual Redemption Fee
- **What it does:** Allows users who enabled `enableMutualRedemption = 1` at creation to exit before maturity.
- **How it is quoted & paid:** Client calls `POST /api/v2/requestEarlySettlement` with a recent signed oracle price message; LP responds with `settlementFeeInSatoshis` (and `settlementPrice`, `renegotiateAfterTimestamp`). Client signs a mutual redemption proposal and calls `POST /api/v2/settleContractEarly`.

### Stream 4 — SideShift.ai Swap Integration
- Integrated via `https://www.bchbull.com/sideshift` (`sideshift.ai`) to onboard users converting other assets into BCH.

---

## 3. How OPTN Hedge Adds Its Own Dev Fee

`@generalprotocols/anyhedge` natively supports arbitrary service/platform fee outputs in the collaborative funding transaction. No smart contract modification is required!

### Verified SDK Mechanisms (`anyhedge-library/lib/anyhedge.ts`)
1. **`anyHedgeManager.addContractFee(contractData, contractFee)`** (`lib/anyhedge.ts:2010-2034`):
   - `contractFee` matches `ContractFeeV2` (`lib/interfaces/versions/v2/contract-data.ts:10-23`):
     ```ts
     export type ContractFeeV2 = {
       name: string;        // Human-readable name shown to user (e.g. "OPTN Hedge Dev Fee")
       description: string; // Explanation of the fee
       address: string;     // Bitcoin Cash address receiving the fee
       satoshis: bigint;    // Fee amount in satoshis (>= DUST_LIMIT = 1332n)
     };
     ```
   - **Constraints enforced by `addContractFee()`:**
     - `satoshis >= DUST_LIMIT` (`BigInt('1332')` in `lib/constants.ts:8`).
     - `(name, address)` pair must be unique within `contractData.fees`.
2. **`anyHedgeManager.registerContractForSettlement(contractRegistrationParameters, optionalServiceFees)`** (`lib/anyhedge.ts:256-275`):
   - Accepts `optionalServiceFees: Array<ContractFee> = []` and forwards `fees: optionalServiceFees` to `POST /api/v2/registerContract`.
3. **`POST /api/v2/proposeContract`** (`lib/interfaces/liquidity-provider.ts:87-94`):
   - `ContractProposalToLiquidityProvider` also accepts `fees?: Array<ContractFee>` when interacting with an LP that supports integrator fees.
4. **Funding transaction outputs** (`examples/custodial.js:228-271`):
   - Every entry in `contractData.fees` becomes an explicit P2PKH/P2SH output in the atomic funding transaction (`outputs.push(createOutput(serviceFee.address, serviceFee.satoshis))`), alongside `1 + contractData.fees.length` output miner fee accounting.

### Implemented Fee: GP Settlement Service Fee (`packages/shared/src/optnFeeConfig.ts`)
OPTN Hedge charges the exact fee returned by General Protocols' `AnyHedgeManager.estimateServiceFee()` (the same duration- and risk-priced Settlement Service Fee schedule BCH Bull used), attached on-chain via `addContractFee()` with the `1332 sat` AnyHedge dust limit enforced. Only the destination address is OPTN's, supplied at runtime via the `OPTN_HEDGE_FEE_RECIPIENT_*` environment variables and not published in this repository.

When `compileP2PContract()` runs in `apps/server/src/services/anyhedgeService.ts`, it splits the fee across active recipients and calls `anyHedgeManager.addContractFee(contractData, fee)` once per recipient (`"OPTN Hedge Dev Fee (CyberAshven)"`, `"OPTN Hedge Dev Fee (Lightswarm)"`, etc.).


---

## 4. Why BCH Bull Cannot Simply Be Copied & Re-Hosted As-Is

### A. Technical Dependency Blocker (Closing Dec 14, 2026)
`app.bchbull.com` is only a compiled single-page frontend (Quasar/Vue JS bundle, **no public source repo** and **no source maps**). Every contract action depends on live GP backend servers:
1. **`https://liquidity.anyhedge.com:443`** — General Protocols' private, closed-source Liquidity Provider server that quotes premiums and funds the opposite side of every user trade. **When BCH Bull closes on Dec 14/15, 2026, GP stops taking new counterparty positions.** Re-hosting a static copy of `app.bchbull.com` without replacing the LP or adding a P2P orderbook will fail whenever a user tries to create a contract.
2. **`https://api.anyhedge.com:443`** — General Protocols' closed-source automated Settlement Service (monitors contracts and submits maturation/liquidation transactions). While AnyHedge does *not* require GP's settlement service (anyone can run their own settlement watcher using `@generalprotocols/anyhedge` + `@generalprotocols/price-oracle`), relying on GP's hosted `api.anyhedge.com` long-term creates third-party dependency risk.
3. **`https://oracles.generalprotocols.com:443`** — General Protocols' PriceOracle relay serving the 9 price feeds (whose metadata `ENDING_TIMESTAMP` values currently extend to **2027-01-15** or **2028-04-15**; see Section 5).

### B. Legal / Copyright Reality
- `https://www.bchbull.com/tandc` (*Ownership of Intellectual Property Rights*) explicitly states that the "BCH BULL" name, trademarks, logos, website content, images, graphics, animations, videos, and text belong solely to General Protocols and may **not** be reused without prior written consent, *"excepting usage allowed for content covered by open source licenses"*.
- `https://anyhedge.com` carries `© 2025 General Protocols · All Rights Reserved` on its website copy and media kit.
- **By contrast, the core protocol repos archived in `/home/cyberpunk/work/optn-hedge-upstream-repos/` are explicitly MIT-licensed:**
  - `anyhedge-contracts` (`@generalprotocols/anyhedge-contracts` v0.12.1) — **MIT**
  - `anyhedge-library` (`@generalprotocols/anyhedge` v2.1.0) — **MIT**
  - `priceoracle-library` (`@generalprotocols/price-oracle` v4.0.0) — **MIT**
  - `priceoracle-client` (`@generalprotocols/oracle-client` v0.0.1) — **MIT**
  - `hedgycash-reference` (`hedgycash` v1.0.0, 2023 open-source AnyHedge web dApp) — **MIT** (with ISC in `package.json`)

**Conclusion:** Building **OPTN Hedge** clean-room under **OPTN Lab** on top of the MIT-licensed AnyHedge & PriceOracle packages gives you full legal ownership, zero copyright risk, clean maintainable TypeScript/Vue/React code, native integration with **OPTNWallet**, and a working counterparty backend (P2P orderbook and/or your own LP) after December 14, 2026.

---

## 5. Complete Protocol, Oracle & API Inventory

### A. Live Price Oracles (Captured Dec 6, 2026 from `liquidityServiceInformation.json` & `oracleMetadata.json`)
All 9 feeds are operated by General Protocols via `https://oracles.generalprotocols.com/` with `60000 ms` (60s) attestation frequency and `7200s` (2h) to `16416000s` (190 days) contract duration bounds:

| Asset / Pair | Oracle Public Key | Scaling | Nominal Units Min–Max | Low Liq Mult | High Liq Mult (Hedge Fixed) | Oracle End Date |
|---|---|---:|---:|---:|---:|---|
| **USD / BCH** | `02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818` | `100` | `100` – `66,000,000` | `0.165` – `0.8713` | `1.1477` – `6` (`10`) | `2028-04-15` |
| **EUR / BCH** | `02bb9b3324df889a66a57bc890b3452b84a2a74ba753f8842b06bba03e0fa0dfc5` | `100` | `100` – `42,000,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2028-04-15` |
| **CNY / BCH** | `030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a` | `100` | `100` – `320,000,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2027-01-15` |
| **XAU / BCH** (Gold) | `021f8338ccd45a7790025de198a266f252ac43c95bf81d2469feff110beeac89dd` | `100000` | `100` – `16,000,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2027-01-15` |
| **XAG / BCH** (Silver) | `02712c349ebb7555b17bdbbe9f7aad5a337fa4179d0680eec3f6c8d77bac9cfa79` | `1000` | `100` – `14,000,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2027-01-15` |
| **BTC / BCH** | `0245a107de5c6aabc9e7b976f26625b01474f90d1a7d11c180bec990b6938e731e` | `1000000` | `100` – `4,400,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2028-04-15` |
| **ETH / BCH** | `038ab22e37cf020f6bbef40111ddc51083a936f0821de56ac01f799cf15b87904d` | `100000` | `100` – `14,000,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2027-01-15` |
| **INR / BCH** | `02e82ad82eb88fcdfd02fd5e2e0a67bc6ef4139bbcb63ce0b107a7604deb9f7ce1` | `1` | `100` – `36,000,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2027-01-15` |
| **PHP / BCH** | `02891f242b141f43f0c983ad00a1bebb3578f092d7c7051c5b4415cf80ff609f90` | `1` | `100` – `36,000,000` | `0.165` – `0.8` | `1.25` – `6` (`10`) | `2027-01-15` |

### B. Settlement Service API v2 (`anyhedge-library/lib/anyhedge.ts`)
- `POST /api/v2/requestToken` — Request an authentication token (`name`).
- `POST /api/v2/estimateFee` — Estimate settlement service fee in satoshis.
- `POST /api/v2/registerContract` — Register contract parameters + optional `fees` for automated settlement.
- `POST /api/v2/submitFunding` — Submit signed funding transaction.
- `GET /api/v2/contractStatus` — Poll current contract status, fundings, and settlement tx.
- `POST /api/v2/submitEarlyMaturation` — Submit mutual/early maturation transaction.

### C. Liquidity Provider API v2 (`anyhedge-library/lib/interfaces/liquidity-provider.ts`)
- `GET /api/v2/liquidityServiceInformation` — Discover settlement service, oracle relay, and constraints per oracle.
- `POST /api/v2/prepareContractPosition` — Obtain LP payout address, mutual-redeem pubkey, and `availableLiquidityInSatoshis`.
- `POST /api/v2/proposeContract` — Propose contract parameters (+ optional integrator `fees`) and receive `liquidityProviderFeeInSatoshis` + `renegotiateAfterTimestamp`.
- `POST /api/v2/fundContract` — Submit taker's signed funding input + dependency tx so LP co-signs and broadcasts.
- `POST /api/v2/requestEarlySettlement` — Request LP quote (`settlementFeeInSatoshis`) for mutual early exit.
- `POST /api/v2/settleContractEarly` — Submit taker's partially signed mutual redemption tx for LP co-signing and broadcast.

*(Note: `app.bchbull.com` also calls `/api/v2/estimateContractPremium` on the LP service and `/api/v2/currentPremiumsV2` on `premiums.anyhedge.com` for UI previews.)*

### D. Price Oracle HTTP API (`repos/priceoracle-client/src/client.ts`)
- `GET /api/v1/oracles`, `/api/v1/prices`, `/api/v1/oracleMessages`, `/api/v1/oracleMetadata`, `/api/v1/priceGraphPoints`, `/api/v2/priceGraphPoints`, `/api/v1/recoveryProgress`.

---

## 6. Three Clean-Room Architectures to Launch OPTN Hedge (OPTN Lab)

### Option A — P2P Orderbook + OPTN Dev Fee *(Recommended First Launch — Zero LP Capital Required)*
- **What you build:**
  1. Clean-room **OPTN Hedge** web dApp (brand/theme for OPTN Lab, integrated with **OPTNWallet** / WalletConnect CashConnect / WIF).
  2. Lightweight **P2P Matchmaker / Orderbook API** (`hedgycash-reference/orderbook` shows the original pattern, upgraded to AnyHedge v0.12 / `@generalprotocols/anyhedge` v2.1.0): makers post offers (asset, side, leverage/protection, duration, optional maker premium/discount); takers match them; both sides collaboratively sign the single funding tx containing the contract output + **OPTN Hedge Dev Fee** output via `addContractFee()`.
  3. **Settlement:** Initially use AnyHedge Settlement Service or a simple cron/Electrum watcher (calling `anyHedgeManager.liquidatePayout()` / `maturePayout()` — permissionless on-chain redemption requires **no special permission** since anyone with the oracle price message can trigger payout!).
- **Pros:** Launch fast with zero balance-sheet risk, zero capital lockup, full legal cleanliness, direct OPTN dev fee revenue on every matched contract.

### Option B — Full BCH Bull Replacement with OPTN Liquidity Provider
- **What you add on top of Option A:**
  - Implement a custom **OPTN Liquidity Provider** service adhering strictly to `repos/anyhedge-library/lib/interfaces/liquidity-provider.ts` (`/api/v2/liquidityServiceInformation`, `/prepareContractPosition`, `/proposeContract`, `/fundContract`, `/requestEarlySettlement`, `/settleContractEarly`).
  - Back it with dedicated BCH liquidity + automated delta hedging on external exchanges (or balanced internal pools).
- **Pros:** Instant 1-click fills for users (identical UX to BCH Bull), capturing **LP premiums + early settlement fees + OPTN dev fee**.

### Option C — Fully Self-Sovereign Infrastructure Stack
- **What you add on top of Option A or B:**
  - **Self-hosted Settlement Service:** Automated watcher backed by your existing BCHN / Fulcrum / Knuth infrastructure (which you already maintain in `BitcoinCash1` / `deploy-latest/`) that scans registered contract UTXOs and submits maturation/liquidation transactions permissionlessly on-chain.
  - **Self-hosted Price Oracles:** Run dedicated OPTN Price Oracles using `@generalprotocols/price-oracle` (`repos/priceoracle-library`) + `priceoracle-specification` so OPTN Hedge continues operating seamlessly even if GP retires any oracle feeds after `2027-01-15` / `2028-04-15`.
