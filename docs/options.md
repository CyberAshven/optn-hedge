# Options without an oracle

An option is the right to swap BCH and dollars at a fixed price (the strike) until a fixed date. The writer locks everything they may have to hand over and asks a premium. Whoever pays the premium becomes the holder and may swap at any time until the end. After the end anybody can pay out a holder who did nothing, and the contract makes that worth doing. On chipnet our bot does it. No price enters the contract, so there is no oracle to trust and nothing that can be liquidated.

The contract is [contracts/option.cash](../contracts/option.cash). Everything needed to write, buy, use, settle, cancel and send home an option without this server is in [crates/optn-core/src/option.rs](../crates/optn-core/src/option.rs): pure functions, no network and no keys. How it compares with the hedge contract, and how to try both, is in [contracts.md](contracts.md).

**The contract has not had an outside audit.** It is on offer on chipnet, with a test dollar that is worth nothing. On mainnet it is the same code and the same contract, and it is off until whoever runs the server names a dollar token or both of them (`OPTION_DOLLAR`).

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

**Without dollars of one's own.** The strike can also come out of the option itself. One transaction takes what the option holds, swaps a part of it with [spot orders](spot.md) and pools of others, pays the strike with that and gives the rest to the holder. So whoever settles needs one small coin and no price of an oracle, and a holder who uses an option needs nothing but their signature. The bot does this when it leaves the holder more, `optn-mm solve` does nothing else, and [crates/optn-core/src/solver.rs](../crates/optn-core/src/solver.rs) has it as pure functions for everybody.

## A hedge that the market settles

The same contract makes a hedge without an oracle. The page **Hedge** offers it as "Settled by: The market". An example, while BCH costs 184.10 dollars:

1. You want to keep the value of 1 BCH for a week, down to a fall of 25%. You lock 1.3333 BCH and offer the right to buy all of it for 184.10 dollars.
2. Somebody who expects a rise buys that right for about 0.33 BCH, which you get at once. Now each side has put in about what it would in a hedge with an oracle: you 1 BCH, they 0.33.
3. At the end somebody brings the 184.10 dollars and takes BCH for them. You have your dollars.
4. If BCH has fallen by more than 25%, the BCH in the contract are worth less than the dollars. Then nobody comes, and you get all 1.3333 BCH back.

| | Hedger | Long side |
| --- | --- | --- |
| Pays at the start | BCH they protect, and the part that the long side pays back at once | The premium and the OPTN fee |
| Gets at the end | The dollars, or all BCH when those are worth less | What the BCH are worth above the dollars |
| Can lose | What BCH falls below the limit | What they paid |
| Liquidation | None. A dip in between changes nothing | None |

- **The premium.** The page suggests one that is about fair if BCH moves by 70% in a year, and that leaves the long side about 0.3% of what is protected, or 3,000 sats where that is more. For a week the hedger pays about 0.5%. For a long hedge it is the long side that pays, because nothing can throw them out of the contract before its end. Both can choose another one.
- **The end takes some hours.** Nobody signs a price, so the auction has to find it. While the price is where it was at the start, a hedge that protects down to a fall of 25% is settled about six hours after its end. The dollars stay the same in that time, and only the long side still gains or loses.
- **The limits.** A hedge protects down to a fall of 15% to 80%, and the premium is between 2.5% that the hedger pays and 10% that they get.
- **The long side may pay the dollars at any time**, so a hedge can end early. The hedger then has the same dollars earlier.
- **What the hedger gets is a dollar token** and not BCH, unless BCH fell below the limit.
- **An offer keeps its price.** It stands for an hour, and for up to another one until the network lets it go home. When BCH moves in that time, the long side takes it only if the move is good for them. The hedger still gets what they agreed to.

A hedge can also have a way out before its end, for the case that BCH falls far: an auction that starts while its BCH are still worth a little more than the dollars. It has a contract of its own and is described in [market-hedge.md](market-hedge.md).

Nothing on the chain says that an option is a hedge. The page shows one as a hedge when it is a right to buy BCH and its premium is at least a tenth of the BCH in it.

## Who writes them

Anybody who has the coins to lock. The form on the page starts with a price and a date that many writers use, so that their options can be compared and bought together: a round price near the one of now, and 12:00 UTC as the end, from a week on always on a Friday. The premium it starts with is about what the option is worth if BCH moves by 70% in a year, with the 12 hours after the end and the satoshis that the dollars sit on. Whoever wants to earn something for the risk asks for more. All of that can be changed. Once you have typed something, the price and the end stay as they are, and only a premium that you have not typed follows the market.

The bot can do it too, and it can take the long side of hedges. If whoever runs it names some days, it keeps rights to sell and rights to buy on offer around the price of now, and puts new ones in the place of the old when BCH moves. On chipnet ours does. What it asks, what limits it and what it can lose is in [crates/optn-mm](../crates/optn-mm/README.md#options-on-offer). The premium is all that a writer earns, and what a sold option costs them when BCH moves far is limited only by the coins they locked.

## What it cannot guarantee

- **That somebody settles.** The contract makes it pay, but somebody has to do it. If nobody does within the 12 hours, the coins go back to the writer and the holder gets nothing. Where only one bot is watching, it could also wait until the share is small. A bot has only so much to pay with, too, and anybody can use that up with options of their own, the writer included. A holder with a lot at stake should use the right by hand before the end.
- **The price at the end.** The holder gets what the swap gains when somebody settles, and BCH can move in those hours.
- **A script can say "not before" but not "not after".** An offer can still be bought after its end. An option can still be used after its end, or settled for next to nothing after the 12 hours, until somebody has sent the coins home. The server does that as soon as the network allows it.
- **The clock of the network is behind.** It is the median time of the last 11 blocks, and every time in the contract follows it. With a block every ten minutes, as on mainnet now, that is about an hour. With a block every minute, as on chipnet now and on mainnet from May 2027, it is some minutes. The contract does not count blocks, and neither does the server in anything it does with options, so nothing else changes for them on that day.
- **The dollars are tokens.** If their issuer fails, the contract still swaps, but for tokens that are worth less.
- **The script does not say what the collateral is**, only that all of it moves on. A buyer has to look at the coin. The page does. `build_take` only checks that the coin fits the kind of option, so whoever calls it compares the token and the amount with what they agreed to.

## Limits of this version

- An option is bought and used as a whole. To sell in parts, write several equal options: one transaction makes up to 20, and one transaction can buy, use or take back several. The website puts up to 7 into one signature, because more do not fit in one message to a phone wallet.
- An option cannot be passed on, and there is no early end that both sides sign.
- At least 10,000 sats of BCH in one option, a premium of at least 546 sats, and at least 2 hours between the end of the offer and the end of the option. This server lists options that run for a year at most.

## The OPTN fee

Whoever buys an option pays the fee once, next to the premium. The page shows it before you sign.

- **How much.** The same rate as in a hedge with an oracle, where the premium is what the long side puts in. It is never more than a tenth of the premium, and an option on which it would be less than 1,000 sats has none.
- **It stands in the offer.** The page of the writer puts the amount and the address into the terms. The contract makes sure that every buyer pays exactly that, with whatever software. It knows no rate and no address of its own, so the rate for new offers can change at any time, and offers that are out keep theirs.
- **Other sites.** Anybody can use the contract with a fee of their own or without one. This server lists an offer when it names the fee of this site.
- **Where it goes.** To a small contract without a key ([contracts/fee_box.cash](../contracts/fee_box.cash)). It can only pay those it was made for. Anybody who knows them may tell it to share out what it holds, and after the first time the chain shows who they are. The server does that once an hour when there are at least 50,000 sats in it. It leaves what a miner paid there straight from a new block to others, because such a coin cannot be spent for about 17 hours and would hold up the rest.
- **Free of it.** Writing, using, settling and taking back cost only the miner fee.

## Transactions

What an option in input `i` owes is in the outputs `2i` and `2i + 1`. So one payment can never count for two options, and one transaction can buy, use or settle several at once. Our hedge offers cannot count one of these outputs either. A contract of somebody else might, if it pays the address of the same writer in the same place, so nobody should put one next to an option without checking that.

| | Output `2i` | Output `2i + 1` | Other inputs | Signed by |
| --- | --- | --- | --- | --- |
| Buy | the bought option with the same collateral | the premium to the writer. The fee is behind everything else, see below | coins of the buyer. The last input is a P2PKH coin of the key that becomes the holder | buyer, for their own coins |
| Use | the strike to the writer | free | coins of the holder | holder |
| Settle | the strike to the writer | the share of the holder | coins of whoever settles | whoever settles, for their own coins |
| Take back | free | free | free | writer |
| Send home | the collateral to the writer | free | free | nobody |

The fees of a purchase count from the end: that of input `i` is output `last - i`. So offers with a fee go first among the inputs, and change goes in front of the fees.

It is one script in two states. The key of the holder is the first push of the redeem script: empty while the option is on offer, 33 bytes once it is bought. The strike of a call is 1,000 sats with the dollars on them, and the collateral of a put is a coin of 2,000 sats with the dollars on it.

## Announcement

The transaction that makes an offer also carries its terms, so any indexer can rebuild the book from the chain:

`OP_RETURN` `4f4f4f33` (`OOO3`) and one push of 137 bytes, integers little endian:

| Bytes | Field |
| --- | --- |
| 33 | public key of the writer |
| 8 | premium in sats |
| 4 | end of the offer, Unix seconds |
| 4 | end of the option, Unix seconds |
| 8 | strike: sats |
| 8 | strike: token amount, 0 for a put |
| 32 | strike: token category in the byte order of the transaction, zeros for a put |
| 8 | fee in sats, 0 for none |
| 32 | hash of the script that the fee goes to (P2SH32), zeros without a fee |

`decode_announcement` reads it and refuses terms the contract could not honour. The offers are the outputs of the same transaction that are locked to `terms.locking_bytecode(None)`. What such an output holds is the collateral. (`OOO1` could not be settled and `OOO2` had no fee. Both were on chipnet only. Nothing here reads them any more, and a server that is updated removes those options from its list. So use them or take them back with the old version first.)

## Dollar tokens

| Network | Symbol | Decimals | Category |
| --- | --- | --- | --- |
| chipnet | TEST-USD | 2 | `9b785712700e540bd2cdf87a62588c7d19987c4da9d93c2a32d00188b90bc7ef` |
| mainnet | PUSD (ParyonUSD) | 2 | `2469acc5afa4b10cb5b5c04afb89c3a3ffd61c5da9c01e26d00951cae2a02544` |
| mainnet | MUSD (Moria v2) | 6 | `905c7a59452f4d2bad9a5d4938dd1c3e08aa77148b34d42ec5d5b7e419216e70` |

`OPTION_DOLLAR` names those that new options on a server may be in: TEST-USD on chipnet unless you say otherwise, and none on mainnet. `OPTION_DOLLAR=PUSD,MUSD` takes both. Each option is in one of them, which its writer chooses, and offers in one never mix with those in the other: the market has prices for each. The page starts with the first one. Options that are open already go on in the dollar they were made in, whatever the setting says later.

The list is part of the code of the page and the server ([crates/optn-core/src/tokens.rs](../crates/optn-core/src/tokens.rs)), so a server cannot pass off another token as a dollar. PUSD and MUSD keep their value with the help of price oracles of their own. The contract does not need them, but the dollars do.

## Test dollars

TEST-USD exists on chipnet only. The name and the decimals are published on chain ([ca216ebb…](https://chipnet.imaginary.cash/tx/ca216ebba32aad8a1641559ed246da7b67d95f8515e7b07119b796a79e74491d)), so wallets can show them. The supply sits in a contract without a key ([contracts/faucet.cash](../contracts/faucet.cash)) at `bchtest:pwvsr00px0klwxljlgfqzwwetxrxnp0m65tq95pwce3qqwknkudm70k0lr7ew`, which gives 10,000.00 to whoever asks, as often as they ask.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/api/v1/options?status=&ended=&publicKeys=&watchedBy=&limit=` | Options, newest first. By default those on offer that have not ended; with `publicKeys` (separated by commas) all that one of these keys wrote or bought. `dollars` names the tokens that new ones may be in, the usual one first, as in `["PUSD", "MUSD"]`. It is empty when the server takes none. `status=bought&ended=true` lists what a bot may settle, hedges in an early auction included. `watchedBy` and `watchPubkey` belong to those ([market-hedge.md](market-hedge.md#for-software)) |
| GET | `/api/v1/options/:id` | One option. The id is the coin of the offer, `txid:vout`, and stays the same when it is bought |
| POST | `/api/v1/options` | List offers: `{ "transactionHex" }` to broadcast, or `{ "txid" }` of a transaction that is already on the network. Listed offers that the same transaction takes back are over with it. An error with status 502 means that nobody knows whether the network has the transaction: send the same one again, not a new one. 503 means that the server has no dollar price yet: try again in a minute |
| POST | `/api/v1/options/fee` | The fee that an offer has to name to be listed here: `{ "terms", "collateral" }` gives `{ "fee": { "satoshis", "scriptHash" } }`, or `null` when there is none. Put it into the terms as `fee` before you sign |
| POST | `/api/v1/options/submit` | Broadcast a signed transaction that buys, uses, settles or takes back listed options, or starts the early auction of a hedge: `{ "signedTransactionHex" }`. Returns all of them |
| GET | `/api/v1/chain/tip` | `height` and `medianTimePast`, the clock that the contract goes by. The time of a settlement has to be earlier than that |
| POST | `/api/v1/chain/utxos` | Coins of `{ "addresses", "tokens": true }`, with those that carry fungible tokens. `inUse` marks those that an open order or a contract waits for |
| POST | `/api/v1/test-dollars` | Broadcast a claim of test dollars, on chipnet only: `{ "signedTransactionHex" }` |

A list has at most 2,000 options. When there are more, those stay that one of the `publicKeys` has bought or signed as the writer, the newest first, and after them the largest, with room for both kinds. So filling the book never hides an option from whoever bought it or wrote it, and pushing out an offer takes a thousand others that each lock more. An offer that nobody bought leaves the list for good a week after its end.

`signedByWriter` says whether the key of the writer signed the transaction that made the offer. Anybody can make one in the name of somebody else, and give away their own coins with it. A bot that keeps count of its options has to count those only that it signed.

The status is `open`, `bought`, `exercised`, `settled` (with `payout`, what the holder got), `expired`, `cancelled`, `refunded` (nobody bought it) or `dropped` (the network does not show its transaction, or did not answer when it was sent; it is `open` again if it turns up). The WebSocket sends `{ "type": "option_updated", "option" }` on every change.

The server never builds a transaction for anybody. The page builds each one itself with `optn-core` as WebAssembly ([crates/optn-wasm](../crates/optn-wasm)), from the terms it shows. If a server lies about an option, the network refuses the transaction and nobody loses a coin.
