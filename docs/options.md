# Options without an oracle

An option is the right to swap BCH and dollars at a fixed price (the strike) until a fixed date. The writer locks everything they may have to hand over and asks a premium. Whoever pays the premium becomes the holder, and only the holder decides whether to swap. No price enters the contract, so there is no oracle to trust and nothing that can be liquidated.

The contract is [contracts/option.cash](../contracts/option.cash). Everything needed to write, buy, use, cancel and send home an option without this server is in [crates/optn-core/src/option.rs](../crates/optn-core/src/option.rs): pure functions, no network and no keys. How it compares with the hedge contract, and how to try both, is in [contracts.md](contracts.md).

**The contract has not had an outside audit.** It is offered on chipnet only, with a test dollar that is worth nothing.

| | The writer locks | The holder may | The writer then gets |
| --- | --- | --- | --- |
| Put, the right to sell BCH | dollars | hand over BCH and take the dollars | the BCH |
| Call, the right to buy BCH | BCH | hand over dollars and take the BCH | the dollars |

## What the contract guarantees

- The premium goes to the writer in the same transaction that makes the buyer the holder, and the writer keeps it whatever happens later.
- Only the holder can use the option. The strike goes to the writer and the collateral to the holder in one transaction: both or neither.
- The writer can take an offer back at any time before somebody buys it, and never after.
- After the end anybody can send the collateral to the writer, and nowhere else. The one who does it may use at most 1,000 sats of it for the miner fee.

## What it cannot guarantee

- **The holder has to act.** Nobody swaps for them. A holder who does nothing until the end loses the right and the premium.
- **A script can say "not before" but not "not after".** An offer can still be bought after its end, and an option still be used after its end, until somebody has sent the coins home. The server does that as soon as the network allows it.
- **The network is about an hour behind.** It measures time as the median of the last 11 blocks. Coins go home an hour or more after the end.
- **The dollars are tokens.** If their issuer fails, the contract still swaps, but for tokens that are worth less.
- **The script does not say what the collateral is**, only that all of it moves on. A buyer has to look at the coin. The page does. `build_take` only checks that the coin fits the kind of option, so whoever calls it compares the token and the amount with what they agreed to.

## Limits of this version

- An option is bought and used as a whole. To sell in parts, write several equal options: one transaction makes up to 20.
- An option cannot be passed on, and there is no early end that both sides sign.
- At least 10,000 sats of BCH in one option, a premium of at least 546 sats, and at least 2 hours between the end of the offer and the end of the option. This server lists options that run for a year at most.
- OPTN takes no fee on options in this version.

## Transactions

The coin of the option is always input 0, and what it owes is always output 0. So one payment can never count for two options.

| | Input 0 | Input 1 | Output 0 | Output 1 | Signed by |
| --- | --- | --- | --- | --- | --- |
| Buy | the offer | a P2PKH coin of the buyer | the bought option with the same collateral | the premium to the writer | buyer, for their own coins |
| Use | the bought option | coins of the holder | the strike to the writer | free | holder |
| Take back | the offer | free | free | free | writer |
| Send home | the offer or the bought option | free | the collateral to the writer | free | nobody |

It is one script in two states. The key of the holder is the first push of the redeem script: empty while the option is on offer, 33 bytes once it is bought. The strike of a call is 1,000 sats with the dollars on them, and the collateral of a put is a coin of 2,000 sats with the dollars on it.

## Announcement

The transaction that makes an offer also carries its terms, so any indexer can rebuild the book from the chain:

`OP_RETURN` `4f4f4f31` (`OOO1`) and one push of 97 bytes, integers little endian:

| Bytes | Field |
| --- | --- |
| 33 | public key of the writer |
| 8 | premium in sats |
| 4 | end of the offer, Unix seconds |
| 4 | end of the option, Unix seconds |
| 8 | strike: sats |
| 8 | strike: token amount, 0 for a put |
| 32 | strike: token category in the byte order of the transaction, zeros for a put |

`decode_announcement` reads it and refuses terms the contract could not honour. The offers are the outputs of the same transaction that are locked to `terms.locking_bytecode(None)`. What such an output holds is the collateral.

## Test dollars

TEST-USD exists on chipnet only. It has 2 decimals and the category `9b785712700e540bd2cdf87a62588c7d19987c4da9d93c2a32d00188b90bc7ef`. The supply sits in a contract without a key ([contracts/faucet.cash](../contracts/faucet.cash)) at `bchtest:pwvsr00px0klwxljlgfqzwwetxrxnp0m65tq95pwce3qqwknkudm70k0lr7ew`, which gives 10,000.00 to whoever asks, as often as they ask.

The list of dollar tokens is part of the code of the page and the server ([crates/optn-core/src/tokens.rs](../crates/optn-core/src/tokens.rs)), so a server cannot pass off another token as a dollar. The list for mainnet is empty until the contract is audited and the tokens are chosen.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/api/v1/options?status=&publicKeys=&limit=` | Options, newest first. By default those on offer that have not ended; with `publicKeys` (separated by commas) all that one of these keys wrote or bought |
| GET | `/api/v1/options/:id` | One option. The id is the coin of the offer, `txid:vout`, and stays the same when it is bought |
| POST | `/api/v1/options` | List offers: `{ "transactionHex" }` to broadcast, or `{ "txid" }` of a transaction that is already on the network |
| POST | `/api/v1/options/:id/submit` | Broadcast a signed purchase, use or cancel: `{ "signedTransactionHex" }` |
| POST | `/api/v1/chain/utxos` | Coins of `{ "addresses", "tokens": true }`, with those that carry fungible tokens |
| POST | `/api/v1/test-dollars` | Broadcast a claim of test dollars, on chipnet only: `{ "signedTransactionHex" }` |

A list has at most 2,000 options. When there are more, those that one of the `publicKeys` has bought stay, and after them the largest, with room for both kinds. So filling the book never hides an option from whoever bought it, and pushing out an offer takes a thousand others that each lock more.

The status is `open`, `bought`, `exercised`, `expired`, `cancelled`, `refunded` (nobody bought it) or `dropped` (the network does not show its transaction, or did not answer when it was sent; it is `open` again if it turns up). The WebSocket sends `{ "type": "option_updated", "option" }` on every change.

The server never builds a transaction for anybody. The page builds each one itself with `optn-core` as WebAssembly ([crates/optn-wasm](../crates/optn-wasm)), from the terms it shows. If a server lies about an option, the network refuses the transaction and nobody loses a coin.
