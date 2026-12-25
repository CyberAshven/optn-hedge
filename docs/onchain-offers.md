# On-chain offers

An on-chain offer is coins locked in a covenant together with the terms its owner accepts. Anyone can fill it by spending it into one AnyHedge v0.12 contract with exactly those terms. The owner signs once, when they post it, and holds no open signing session.

The contract is [contracts/offer.template.cash](../contracts/offer.template.cash). Everything needed to read, fill, cancel and refund offers without this server is in [crates/optn-core/src/offer.rs](../crates/optn-core/src/offer.rs): pure functions, no network and no keys. [crates/optn-wasm](../crates/optn-wasm) makes them usable from a web page.

**The covenant has not had an outside audit.** Until it has, a server for mainnet takes no on-chain offers unless `ONCHAIN_OFFERS=on` is set, and `MAX_ORDER_LOTS` should stay low there. A server that takes none refuses to list, fill and match them. It still cancels those it knows and sends expired ones home.

## What the covenant guarantees

- The contract it funds has the agreed oracle, size, liquidation prices, duration and payout addresses. The covenant rebuilds the AnyHedge script and compares the output byte for byte.
- The start price is signed by the agreed oracle, inside the accepted price range, and its timestamp is inside the offer's window.
- The owner spends at most their share of the contract, their limit premium, the fee allowance (`feeBps` of the nominal value) and `fixedCostSatoshis` per fill. Everything else returns to the owner, or stays in the same offer with fewer lots.
- The owner can cancel at any time with their key.
- After `refundTime` anyone can send the coins back to the owner, and nowhere else.

## What it cannot guarantee

BCH script cannot tell whether a signed price is the latest one. A filler may use any price signed inside the window that is inside the range, so an offer behaves like a limit order: expect to be filled at the edge of the range when the price moves. Post short windows and narrow ranges.

A filler can also wait. If the price passes through your range and later reaches your liquidation price, a fill at the older price opens a contract that is liquidated at once, and you lose the collateral. This is why this server's book only lists offers that rest for a limited time: half the contract's duration at most, and 1 day on the long side of a 4x long, 3 days where the liquidation price is up to 100% away, and 7 days elsewhere (`maxOfferWindowSeconds`). The covenant itself only knows the window in the offer. A later version of the covenant could rule this out by not letting liquidation start until some time after the start price.

This server only fills offers at the latest signed price, checked against Chainlink.

## Announcement

The transaction that funds an offer also carries its terms, so any indexer can rebuild the book from the chain:

`OP_RETURN` `4f484f31` (`OHO1`) and one push of 117 bytes, integers little endian:

| Bytes | Field |
| --- | --- |
| 33 | owner public key |
| 1 | flags: bit 0 is the side (1 = long), bit 1 is a simple hedge |
| 33 | oracle public key |
| 4 | nominal oracle units per lot |
| 2 | low liquidation price, bps of the start price |
| 4 | high liquidation price, bps of the start price |
| 4 | duration in seconds |
| 2 | limit premium in bps, signed: the most a short pays, the least a long receives |
| 2 | fee allowance in bps |
| 4 | fixed cost in sats per fill |
| 4, 4 | lowest and highest start price |
| 4, 4 | first and last start message timestamp |
| 4 | refund time |
| 4 | smallest partial fill in lots |
| 4 | lots |

`decodeOfferAnnouncement` reads it and rejects terms the covenant could not honour. The offer sits on the output whose locking bytecode is `offerLockingBytecode(terms)`.

## Fill transaction

Positions are fixed, so one output can never satisfy two offers:

| | Inputs | Outputs |
| --- | --- | --- |
| 0 | short side: a short offer, or P2PKH coins | the AnyHedge contract |
| 1 | long side: a long offer, or P2PKH coins | change or remainder of a short offer |
| 2 and up | more P2PKH coins | output 2 is change or remainder of a long offer; the rest is free |

`build_fill` builds it from two offers, or from one offer and your own coins. Two matched offers need no signature at all. The difference between the two limit premiums, and any part of the fee allowance you do not use, is yours to place in the free outputs.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/api/v1/onchain-offers?status=&seriesId=&limit=` | Offers with terms, fills and the coin that holds them now (default `status=open`) |
| GET | `/api/v1/onchain-offers/:id` | One offer; the id is the funding outpoint `txid:vout` and survives partial fills |
| POST | `/api/v1/onchain-offers/prepare` | Unsigned funding transaction for new terms (`PrepareOfferRequest`) |
| POST | `/api/v1/onchain-offers` | List an offer: `{ "transactionHex" }` to broadcast, or `{ "txid" }` of one already on the network |
| POST | `/api/v1/onchain-offers/:id/take` | Unsigned fill with the caller's own coins (`TakeOnchainOfferRequest`) |
| POST | `/api/v1/onchain-offers/:id/cancel` | Unsigned cancel |
| POST | `/api/v1/onchain-offers/:id/submit` | Broadcast a signed take or cancel: `{ "signedTransactionHex" }` |

The server only prepares; the signer decides. The web page builds a new offer and a cancel itself, with `build_offer_terms`, `build_offer_funding` and `build_offer_cancel`, and it checks the oracle signature on the price first (`check_signed_price`). A take is prepared by the server, because it knows the fee. Rebuild it before signing: `check_prepared_take` in [crates/optn-core/src/checks.rs](../crates/optn-core/src/checks.rs) does this.

A taker must check the oracle signature on the start price as well. The covenant checks it too, but a taker cannot see that the other input really is an offer: a server could invent an offer and a price, and the taker's signature would still be valid. The web page and the market maker refuse a price without a valid signature, an old price, and anything that differs from what they asked for.

The book lists an offer when it belongs to a listed series, holds enough coins to be filled in its smallest steps, allows the usual fixed cost per fill, and accepts a price within a factor of two of the current one. Offers are listed best price first, then oldest first.

An offer or a fill that disappears from the chain before it confirms is undone, but only after at least 5 looks in a row over at least 10 minutes. If it comes back, the server picks it up again.

The contract address follows from the two keys, the size and the signed start price. The server does not open the same contract twice at one price; the next price, about a minute later, gives a new address. If somebody else does it, the contract record follows one coin after the other until both are settled.

Fills made elsewhere are picked up from the chain, recorded and settled like any other contract.
