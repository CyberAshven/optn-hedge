# Spot orders: BCH against dollars now

A spot order sells BCH for a dollar token, or buys it, at a price its maker names. Anybody can fill it, whole or in parts, until the maker takes it back or it ends. Nobody has to be online for that, and nobody holds the money of somebody else: the order is a coin that is locked to its own terms.

The contract is [contracts/spot_order.cash](../contracts/spot_order.cash). Everything needed to place, fill, take back and send home an order without this server is in [crates/optn-core/src/spot.rs](../crates/optn-core/src/spot.rs): pure functions, no network and no keys.

**The contract has not had an outside audit.** It is on offer on chipnet, with a test dollar that is worth nothing. On mainnet it is the same code and the same contract, and it is off until whoever runs the server names a dollar token (`SPOT_DOLLAR`).

| | The order holds at first | Whoever fills it | The maker gets |
| --- | --- | --- | --- |
| Sell BCH | BCH | Puts in dollars and takes BCH | The dollars |
| Buy BCH | Dollars | Puts in BCH and takes dollars | The BCH |

## What the contract enforces

- **The price.** For every satoshi that changes hands the order gets its price or better. What does not come out even is rounded in favour of the order.
- **Parts.** One fill is at least the smallest part that the order names. What is filled stays in the order next to what is left, so one order costs its maker one transaction, and not one for every fill.
- **The way home.** When less than the smallest part is left, or after the end, anybody can send everything that the order holds to the maker, and nowhere else, for a miner fee of at most 1,000 sats. Our server does that.
- **Taking it back.** The maker can do that at any time with one signature, and gets everything that the order holds.
- **What the contract does not see.** An NFT of the same category as the dollars, without rights of its own, can be put into an order by somebody who fills it. It takes nothing away from the maker. The order is off the book from then on. Its maker can take it back or place a new one in its place as before, and otherwise it goes home when it is filled or over. When no dollars are left in it, the contract wants the NFT to go along, and whoever sends a finished order home can always leave one in it. The pages and bots here leave coins with an NFT alone, so the maker then sees that BCH, or those dollars, only in a wallet that shows NFTs.
- **The fee.** An order can name a fee that whoever fills it pays on top, as a part of the BCH that changes hands. The maker never pays it.

The end is a promise of this server and not of the contract: the contract lets anybody send the order home after it, and until somebody has done so, somebody can still fill it at its price.

## Prices, and who makes them

People make the price here. The page shows it next to the price that the oracle signs, and warns when an order is far away from it. No contract reads either of them. When people and oracle disagree, somebody can buy on one side and sell on the other, and that brings the two together.

- **Several orders at once.** One transaction can fill up to 20 orders, of both sides. So somebody who finds a buyer above a seller can fill both with one signature, and keeps the difference.
- **Together with options.** What an order owes stands at its own place in the transaction, so a payment never counts twice. One transaction can take the BCH of an option that has ended, sell it into spot orders and pay the strike with those dollars. Whoever does that for others is called a solver, and needs one small coin: [crates/optn-mm](../crates/optn-mm/README.md#solving-one-small-coin-is-enough) has one that anybody can run with one command.
- **Together with pools.** Coins that swap with anybody by a fixed formula fit into the same transaction, and fill in where the orders are more expensive.
- **Exact amounts.** Dollars have a smallest unit, for example a cent, so a fill can differ a little from what was asked for. Whoever buys BCH pays whole units and gets all that they buy, which can be up to one more unit's worth. Whoever sells BCH gets whole units, and keeps the BCH that would pay for a part of one, unless the order allows no smaller fill. A sale that would bring less than one unit is refused.
- **Small options.** An order lets one fill be 0.01 BCH or more, and the fee comes on top. So an option about 0.01 BCH cannot pay its strike like this, and one about 0.02 BCH or more can. When an order swaps more than the strike needs, the rest goes to the holder of the option.

## For other websites and bots

| Request | What it does |
| --- | --- |
| `GET /api/v1/spot` | The orders that can be filled, for each side the best price first, the last trades, and what a new order here has to name: `dollars`, `fee` and `leastSatoshis` |
| `GET /api/v1/spot?publicKeys=KEY,KEY` | Every order of these makers, newest first, also those that are over |
| `GET /api/v1/spot/ID` | One order, by the coin that it began as |
| `POST /api/v1/spot` | Lists an order: `{ "transactionHex": "..." }` to send it, or `{ "txid": "..." }` when it is on the chain already |
| `POST /api/v1/spot/submit` | Sends a signed transaction that fills or takes back orders: `{ "signedTransactionHex": "..." }` |

Anybody can place an order in the name of somebody else, and pays for it. `signedByMaker` says whether the maker's own key signed the transaction of an order. Orders for which it did not stand last in the list of a maker. `nft` is the commitment of an NFT that somebody has put into an order, and such an order is not in the book.

When the network refuses a transaction, the server looks at its orders at once. An order that is gone is off the book as soon as the chain server shows that, which takes it a second or two after the transaction that took the order. Then a program can try again right away with the others.

Amounts are text, because they can be larger than what JavaScript counts exactly. Pages that are connected (`/ws`) get `spot_updated` with the whole order whenever something happens to it.

The terms stand in the transaction that places the order, so any server can list it from the transaction alone, and every fill can be read from the chain. An order that left the chain again, for example because another transaction took its place, goes back to where the chain says it is.

This server lists orders that name its own fee, let one fill be 0.01 BCH or more, are no larger than `MAX_ORDER_LOTS` and end within a year. Without fee recipients there is no fee, and the smallest part is 0.0001 BCH.
