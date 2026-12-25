# Options without an oracle

An option is the right to swap BCH and dollars at a fixed price (the strike) until a fixed date. The writer locks everything they may have to hand over and asks a premium. Whoever pays the premium becomes the holder and may swap at any time until the end. A holder who does nothing is normally paid out by a bot after the end. No price enters the contract, so there is no oracle to trust and nothing that can be liquidated.

The contract is [contracts/option.cash](../contracts/option.cash). Everything needed to write, buy, use, settle, cancel and send home an option without this server is in [crates/optn-core/src/option.rs](../crates/optn-core/src/option.rs): pure functions, no network and no keys. How it compares with the hedge contract, and how to try both, is in [contracts.md](contracts.md).

**The contract has not had an outside audit.** It is offered on chipnet only, with a test dollar that is worth nothing.

| | The writer locks | The holder may | The writer then gets |
| --- | --- | --- | --- |
| Put, the right to sell BCH | dollars | hand over BCH and take the dollars | the BCH |
| Call, the right to buy BCH | BCH | hand over dollars and take the BCH | the dollars |

## What the contract guarantees

- The premium goes to the writer in the same transaction that makes the buyer the holder, and the writer keeps it whatever happens later.
- Until the end only the holder can use the option. The strike goes to the writer and the collateral to the holder in one transaction: both or neither.
- After the end anybody can settle it for the holder, and has to pay the holder at least the share described below.
- The writer can take an offer back at any time before somebody buys it, and never after.
- An offer that nobody bought can be sent home by anybody after the end of the offer, and an option that nobody used or settled 12 hours after its own end. The collateral then goes to the writer and nowhere else. The one who does it may use at most 1,000 sats of it for the miner fee.

## What happens at the end

For 12 hours after the end anybody may do the swap in the place of the holder: deliver the strike to the writer, give the holder a share of the collateral and keep the rest. The contract sets the least that this share may be:

`share = collateral × (seconds left / 43,200)²`

It starts at everything and falls to nothing. So nobody has to tell the contract what BCH is worth. Whoever settles has to find out for themselves when the swap pays, and whoever waits for more risks that somebody else is first. What the holder gets is what the swap gains at the market, less what the fastest one asks for the work.

| What the swap gains, as a part of the collateral | The share has fallen that far after |
| --- | --- |
| 90% | 37 minutes |
| 50% | 3 hours 31 minutes |
| 20% | 6 hours 38 minutes |
| 10% | 8 hours 13 minutes |
| 1% | 10 hours 48 minutes |

An option that is worth nothing is not worth settling, and goes home after the 12 hours.

The market maker bot in [crates/optn-mm](../crates/optn-mm) settles options too. It does not wait for the least: it gives the holder the whole gain at the current price, less 0.5% of the strike and about 2,000 sats for its costs. The price it goes by is the signed one of the dollar series, and without one from the last ten minutes it waits. It pays at most 1 BCH a day for the strikes of puts, unless whoever runs it sets another limit. It runs next to this server on chipnet, and anybody can run another one.

## Who writes them

Anybody who has the coins to lock. The form on the page starts with a price and a date that many writers use, so that their options can be compared and bought together: a round price near the one of now, and 12:00 UTC as the end, from a week on always on a Friday. The premium it starts with is about what the option is worth if BCH moves by 70% in a year, with the 12 hours after the end and the satoshis that the dollars sit on. Whoever wants to earn something for the risk asks for more. All of that can be changed. Once you have typed something, the price and the end stay as they are, and only a premium that you have not typed follows the market.

The bot can do it too. If whoever runs it names some days, it keeps rights to sell and rights to buy on offer around the price of now, and puts new ones in the place of the old when BCH moves. On chipnet ours does. What it asks, what limits it and what it can lose is in [crates/optn-mm](../crates/optn-mm/README.md#options-on-offer). The premium is all that a writer earns, and what a sold option costs them when BCH moves far is limited only by the coins they locked.

## What it cannot guarantee

- **That somebody settles.** The contract makes it pay, but somebody has to do it. If nobody does within the 12 hours, the coins go back to the writer and the holder gets nothing. Where only one bot is watching, it could also wait until the share is small. A bot has only so much to pay with, too, and anybody can use that up with options of their own, the writer included. A holder with a lot at stake should use the right by hand before the end.
- **The price at the end.** The holder gets what the swap gains when somebody settles, and BCH can move in those hours.
- **A script can say "not before" but not "not after".** An offer can still be bought after its end. An option can still be used after its end, or settled for next to nothing after the 12 hours, until somebody has sent the coins home. The server does that as soon as the network allows it.
- **The network is up to an hour or so behind.** It measures time as the median of the last 11 blocks, and every time in the contract follows that clock.
- **The dollars are tokens.** If their issuer fails, the contract still swaps, but for tokens that are worth less.
- **The script does not say what the collateral is**, only that all of it moves on. A buyer has to look at the coin. The page does. `build_take` only checks that the coin fits the kind of option, so whoever calls it compares the token and the amount with what they agreed to.

## Limits of this version

- An option is bought and used as a whole. To sell in parts, write several equal options: one transaction makes up to 20, and one transaction can buy, use or take back several. The website puts up to 8 into one signature, because more do not fit in one message to a phone wallet.
- An option cannot be passed on, and there is no early end that both sides sign.
- At least 10,000 sats of BCH in one option, a premium of at least 546 sats, and at least 2 hours between the end of the offer and the end of the option. This server lists options that run for a year at most.
- OPTN takes no fee on options in this version.

## Transactions

What an option in input `i` owes is in the outputs `2i` and `2i + 1`. So one payment can never count for two options, and one transaction can buy, use or settle several at once. Our hedge offers cannot count one of these outputs either. A contract of somebody else might, if it pays the address of the same writer in the same place, so nobody should put one next to an option without checking that.

| | Output `2i` | Output `2i + 1` | Other inputs | Signed by |
| --- | --- | --- | --- | --- |
| Buy | the bought option with the same collateral | the premium to the writer | coins of the buyer. The last input is a P2PKH coin of the key that becomes the holder | buyer, for their own coins |
| Use | the strike to the writer | free | coins of the holder | holder |
| Settle | the strike to the writer | the share of the holder | coins of whoever settles | whoever settles, for their own coins |
| Take back | free | free | free | writer |
| Send home | the collateral to the writer | free | free | nobody |

It is one script in two states. The key of the holder is the first push of the redeem script: empty while the option is on offer, 33 bytes once it is bought. The strike of a call is 1,000 sats with the dollars on them, and the collateral of a put is a coin of 2,000 sats with the dollars on it.

## Announcement

The transaction that makes an offer also carries its terms, so any indexer can rebuild the book from the chain:

`OP_RETURN` `4f4f4f32` (`OOO2`) and one push of 97 bytes, integers little endian:

| Bytes | Field |
| --- | --- |
| 33 | public key of the writer |
| 8 | premium in sats |
| 4 | end of the offer, Unix seconds |
| 4 | end of the option, Unix seconds |
| 8 | strike: sats |
| 8 | strike: token amount, 0 for a put |
| 32 | strike: token category in the byte order of the transaction, zeros for a put |

`decode_announcement` reads it and refuses terms the contract could not honour. The offers are the outputs of the same transaction that are locked to `terms.locking_bytecode(None)`. What such an output holds is the collateral. (`OOO1` was a first version on chipnet that could not be settled. Nothing here reads it any more, and a server that is updated removes those options from its list. So use them or take them back with the old version first.)

## Test dollars

TEST-USD exists on chipnet only. It has 2 decimals and the category `9b785712700e540bd2cdf87a62588c7d19987c4da9d93c2a32d00188b90bc7ef`. The name and the decimals are published on chain ([ca216ebb…](https://chipnet.imaginary.cash/tx/ca216ebba32aad8a1641559ed246da7b67d95f8515e7b07119b796a79e74491d)), so wallets can show them. The supply sits in a contract without a key ([contracts/faucet.cash](../contracts/faucet.cash)) at `bchtest:pwvsr00px0klwxljlgfqzwwetxrxnp0m65tq95pwce3qqwknkudm70k0lr7ew`, which gives 10,000.00 to whoever asks, as often as they ask.

The list of dollar tokens is part of the code of the page and the server ([crates/optn-core/src/tokens.rs](../crates/optn-core/src/tokens.rs)), so a server cannot pass off another token as a dollar. The list for mainnet is empty until the contract is audited and the tokens are chosen.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/api/v1/options?status=&ended=&publicKeys=&limit=` | Options, newest first. By default those on offer that have not ended; with `publicKeys` (separated by commas) all that one of these keys wrote or bought. `status=bought&ended=true` lists what a bot may settle |
| GET | `/api/v1/options/:id` | One option. The id is the coin of the offer, `txid:vout`, and stays the same when it is bought |
| POST | `/api/v1/options` | List offers: `{ "transactionHex" }` to broadcast, or `{ "txid" }` of a transaction that is already on the network. Listed offers that the same transaction takes back are over with it. An error with status 502 means that nobody knows whether the network has the transaction: send the same one again, not a new one |
| POST | `/api/v1/options/submit` | Broadcast a signed transaction that buys, uses, settles or takes back listed options: `{ "signedTransactionHex" }`. Returns all of them |
| GET | `/api/v1/chain/tip` | `height` and `medianTimePast`, the clock that the contract goes by. The time of a settlement has to be earlier than that |
| POST | `/api/v1/chain/utxos` | Coins of `{ "addresses", "tokens": true }`, with those that carry fungible tokens. `inUse` marks those that an open order or a contract waits for |
| POST | `/api/v1/test-dollars` | Broadcast a claim of test dollars, on chipnet only: `{ "signedTransactionHex" }` |

A list has at most 2,000 options. When there are more, those stay that one of the `publicKeys` has bought or signed as the writer, the newest first, and after them the largest, with room for both kinds. So filling the book never hides an option from whoever bought it or wrote it, and pushing out an offer takes a thousand others that each lock more. An offer that nobody bought leaves the list for good a week after its end.

`signedByWriter` says whether the key of the writer signed the transaction that made the offer. Anybody can make one in the name of somebody else, and give away their own coins with it. A bot that keeps count of its options has to count those only that it signed.

The status is `open`, `bought`, `exercised`, `settled` (with `payout`, what the holder got), `expired`, `cancelled`, `refunded` (nobody bought it) or `dropped` (the network does not show its transaction, or did not answer when it was sent; it is `open` again if it turns up). The WebSocket sends `{ "type": "option_updated", "option" }` on every change.

The server never builds a transaction for anybody. The page builds each one itself with `optn-core` as WebAssembly ([crates/optn-wasm](../crates/optn-wasm)), from the terms it shows. If a server lies about an option, the network refuses the transaction and nobody loses a coin.
