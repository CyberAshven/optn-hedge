# Covenants

The CashScript sources of what OPTN Hedge puts on the chain, and what they compile to:

- `offer.template.cash`: an on-chain offer for a hedge contract. The AnyHedge v0.12 bytecode from `vendor/anyhedge-contracts` is put into it.
- `option.cash`: an option without an oracle, and the hedge that the market settles.
- `market_hedge.cash`: the same hedge with a way out before its end.
- `fee_box.cash`: collects the fees that options name and shares them out.
- `spot_order.cash`: an order that sells or buys BCH for a dollar token at a price.
- `faucet.cash`: gives out test dollars on chipnet.
- `delphi_feed.cash`: chipnet-only stand-in for an on-chain Delphi v2 price token.
- `delphi_hedge.cash`: chipnet-only experimental hedge contract settled from a Delphi v2 price token commitment.

`npm run build` compiles them with the pinned `cashc` and writes the artifacts and the bytecode that `crates/optn-core` uses. `npm run check` recompiles and fails when the committed output differs.

The compiler lives in this folder with its own lockfile because it needs a newer libauth than the app. It is not used at runtime.

```bash
cd contracts
npm ci --ignore-scripts
npm run check
```

None of these covenants has had an outside audit.

## The offer

The tests are in `packages/core/src/offers.test.ts`: every way to spend an offer in the BCH 2026 VM, each check with a transaction that breaks only that one, and one unit on both sides of each limit. `crates/optn-core/examples/offer_cases.rs` builds the transactions, with the code the server runs. `crates/optn-core/tests` holds that code to 300 random contracts of the vendored AnyHedge library.

The offer was also run on chipnet on 2026-12-22 against real nodes: two offers matched with a partial fill ([4e517473…](https://chipnet.imaginary.cash/tx/4e5174731e9ee98ad654ea883c37931ce04529bd38a468acf244eeb100c3eab1)), a take by the market maker, a partial take of a long offer, a cancel, a refund of an expired offer that needed no signature ([50ee9bde…](https://chipnet.imaginary.cash/tx/50ee9bde81ce4848e6964a53137161ac1715f0a9e72c3fb1898dc3a4da1e6012)), and a contract opened by the covenant that then settled at maturity ([90df3995…](https://chipnet.imaginary.cash/tx/90df3995fdc7cc233c989395616f07d9218682be5f32e210c1123ff60d51f72d)).

The format and the rules are described in [docs/onchain-offers.md](../docs/onchain-offers.md).

## The option

The tests are in `packages/core/src/options.test.ts`: every function of both kinds in the BCH 2026 VM, each check with a transaction that breaks only that one, and one unit on both sides of each limit. The transactions are the ones the website builds.

The version before this one, which had no fee, was run on chipnet on 2026-12-23 through the website, the server and the bot:

| | Puts | Calls |
| --- | --- | --- |
| Bought, four with one signature | [3ccdaf91…](https://chipnet.imaginary.cash/tx/3ccdaf9135c7672a47bf311af22266eefacb3b49cccdf30d2253b897f32dc275) | [de04a6ee…](https://chipnet.imaginary.cash/tx/de04a6eee85c7bfdb1a98491f8eb579f34f73bae5e38139c1ae6750feb6801ee) |
| Used, two with one signature | [977527ed…](https://chipnet.imaginary.cash/tx/977527ed8c5e60828ce309c128317fc710f7fe2e2f465edb59aeb70bb98546c0) | [e16737d8…](https://chipnet.imaginary.cash/tx/e16737d8a94daaee98f9cb04290949ca768c33de1685a0a8febc6700180f8c72) |
| Settled by the bot after the end, without the holder | [a0cefe69…](https://chipnet.imaginary.cash/tx/a0cefe69cc4d574ff598c25ae784b553419247e05d5ec26b7a78645effe6b767), [a5ccd425…](https://chipnet.imaginary.cash/tx/a5ccd425860d23ed0f970cf8592254a148508deb0cceda603a74037693180e0f), [d8993e9f…](https://chipnet.imaginary.cash/tx/d8993e9fe6cbacabfc88bb4919fb2df0c551514aef0d3de6235b86c4a87d2cda) | [e1480e0e…](https://chipnet.imaginary.cash/tx/e1480e0eeb883f7b46cffbdc74cf0dc09143d266539a7f3609fd36bfa9a13266), [e3ff173b…](https://chipnet.imaginary.cash/tx/e3ff173b3d6bd42752194088f432ec06c5629ba8f8dbaa9c98c2cefa7eea1202) |
| Taken back by the writer | [cdfcec27…](https://chipnet.imaginary.cash/tx/cdfcec27f3a174bf4616b057081873fed0dd64dfec80e5cc530ef6156c17d1e7) | [98a8710c…](https://chipnet.imaginary.cash/tx/98a8710c495d20d90d161c560257fd839ea90ad5b47ebb4a3cedd60d600fcd26) |
| Not bought, sent home by the server | [4e33f349…](https://chipnet.imaginary.cash/tx/4e33f3496317d43bc4a32ee2071efc3e4d4254bd7bea75166daf6245330dd004) | [eebea535…](https://chipnet.imaginary.cash/tx/eebea535ecaa2ccf584d698d9907858994bed36cb189c1437c9b7c7af49eb870) |

The bot paid 38.18 of the 40.00 dollars in each put, whose strike was 0.01 BCH, and 0.00797 of the 0.01 BCH in each call, whose strike was 0.36 dollars.

The format and the rules are described in [docs/options.md](../docs/options.md).

## The hedge that can end early

It is the option with one more state. The tests of a call in `packages/core/src/options.test.ts` run on it as well, and `packages/core/src/market-hedge.test.ts` has the early auction: who may start it and when, the share at each step of the coin's age, the way back, and one unit on both sides of each limit.

Whoever starts one pays the miners for it. Bringing it back, or sending it home, may cost the coin 1,150 sats. The miners take 1,090 for the largest terms.

The rules are described in [docs/market-hedge.md](../docs/market-hedge.md).

## The fee box

An option names the fee and the script it goes to, and the buyer pays it in the purchase. That script is the fee box. It has no key: anybody may spend its coins, and they can only go to the recipients it was made for, in equal parts. The contract holds one hash over all of them, so the address of the box does not say who they are until it shares for the first time.

- At least 50,000 sats in all, so that nobody can hand them out in crumbs. The miner gets at most 200 sats for each input and 200 more.
- Every input has to be a coin of the box, and one transaction takes up to 40 of them. Beside another contract, such as an option that a recipient wrote, a share could count twice: as the share and as what that contract owes to the same address.
- Every coin holds at least 200 sats, so that empty ones cannot raise what the miner gets.
- Further outputs are free, and so is what does not divide evenly.
- The outputs of the recipients carry no token, because a wallet that does not know tokens would hide such a coin.

The tests are in the same file as those of the offer, with one to three recipients and one unit on both sides of each limit.

## The Delphi hedge (chipnet experiment)

`delphi_feed.cash` and `delphi_hedge.cash` are experimental and strictly chipnet-only. Neither has had an outside audit, and mainnet refuses them.

`TestDelphiFeed` holds a single mutable NFT with a 26-byte little-endian price commitment matching mainnet Delphi v2 (`priceTimestamp`, `feeWord` in 100-sat units, `sequence`, `priceCents`, `reserved`, `medianTime`). Anyone may spend it via `use()` by recreating the exact token, commitment, and script with `feeWord * 100` extra satoshis. `DelphiHedge` spends the feed token in `inputs[0]` and pairs each contract at `inputs[i]` (`i >= 1`) with its payouts in `outputs[2*i]` and `outputs[2*i+1]`, allowing batched settlements sharing one feed spend while keeping `DelphiHedge` payout slots aligned with `OptnOption` (`2*i`/`2*i+1`) and separated from `OptnOffer` fills (which require `outputs[0]` as an AnyHedge contract).

The format, timing window, and limits are described in [docs/delphi-hedge.md](../docs/delphi-hedge.md).
