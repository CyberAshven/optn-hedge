# The market: what BCH costs on a later day

Both contracts let two people agree today on a price for later. So every offer in the order book says what BCH costs on some later day. The page **Market** (`#market`) shows the best offer to sell to and the best one to buy from, for every end date, and how far apart the two are. `GET /api/v1/market` gives the same numbers to any website or bot, without a key.

**These prices are only shown.** No contract settles on them and none is liquidated by them. While the order book is small, one person can move them with little money. So do not pay anybody by them either.

**The price of now comes from two sides.** The page shows the one that the oracle signs and the one of Chainlink, and next to them what people pay each other right now in [spot orders](spot.md). When the two sides are far apart, somebody can earn the difference, and doing so brings them together. Our order book adds what the later days cost. For the options that comes from the offers alone.

## Where a price comes from

| | With an oracle: hedge contract | Without an oracle: options |
| --- | --- | --- |
| End dates | 1, 7, 30 and 90 days from now | Every day (in UTC) on which an option on offer ends |
| Sell BCH at | You take the hedge side: `price now / (1 + premium)` | You buy the right to sell: `dollars / (BCH + premium + fee)` |
| Buy BCH at | You take the long side: `price now / (1 + premium)` | You buy the right to buy: `dollars / (BCH - premium - fee - 1,000 sats)` |
| What you get at the end | This price. The contract ends early when BCH falls to half of the start price or rises to ten times | This price or a better one, because you never have to use the right |
| What else is in it | The price the oracle signs now. The order book only adds the premium | Nothing. The offers alone make the price |

The hedge side pays the premium to the long side, and gets it when it is negative. The 1,000 sats of a right to buy are what the dollars sit on.

**BCH now, in spot orders:** you sell to the best order that buys and buy from the best one that sells. The OPTN fee that an order names is in the price, and the miner fee is not.

- **Rounding.** To a cent, against whoever takes the offer: down for selling, up for buying.
- **Size.** A price counts when at least 0.01 BCH is on offer at it or a better one. Smaller offers count together. So nobody can set a price with dust.
- **Fees.** The premium is in the price, and so is the OPTN fee that an option names. The miner fee is not, and neither is the OPTN fee of a hedge contract with an oracle.
- **Spread and middle.** The spread is what buying costs more than selling brings in, and the middle is halfway between them. The spread is below zero while two orders that fit each other wait for the next round of the auction.
- **Nothing on offer.** A side that nobody offers is empty, and then there is no spread and no middle either. No price is ever made up or guessed from other dates.
- **Paused.** When no hedge contract could start, there are no prices for one. That is so while the last signed price is more than two minutes old, or does not agree with Chainlink.
- **Last trade.** For hedge contracts the premium of the last round that matched somebody. For spot orders the last swap of 0.01 BCH or more. For options the last sale of 0.01 BCH or more that this server saw, among the options that have not ended. Anybody can trade with themselves, so the last trade proves nothing.

**Who makes these prices.** Everybody who places an offer. On chipnet most of them come from [our bot](../crates/optn-mm), which keeps both sides on offer for every end date. It takes the signed price of now and adds its premium, so these prices follow the outside price and do not find one of their own. That changes only when others offer something better.

The leveraged series and the offers in the order book are not in it. The order book has contracts with dates and limits of their own, which cannot be compared.

## The answer

```json
{
  "network": "chipnet",
  "asOfMs": 1798049183657,
  "oracle": { "price": 182.55, "atMs": 1798049167000 },
  "chainlink": { "price": 182.49, "atMs": 1798048781000, "way": "bnb-chain" },
  "hedges": [
    {
      "seriesId": "USD-HEDGE-7D",
      "unitCode": "USD",
      "days": 7,
      "sell": { "price": 182.09, "satoshis": "5477951", "premiumBps": 25, "place": "auction" },
      "buy": { "price": 183.01, "satoshis": "5477951", "premiumBps": -25, "place": "offers" },
      "spread": 0.92,
      "middle": 182.55,
      "last": { "premiumBps": 10, "atMs": 1798047694502 }
    }
  ],
  "options": [
    {
      "category": "9b785712700e540bd2cdf87a62588c7d19987c4da9d93c2a32d00188b90bc7ef",
      "symbol": "TEST-USD",
      "day": 1799280000,
      "sell": { "price": 159.26, "satoshis": "5000000", "premiumBps": 172, "strike": 162, "expiry": 1799323200 },
      "buy": null,
      "spread": null,
      "middle": null,
      "last": { "kind": "put", "price": 159.26, "atMs": 1798049100000 }
    }
  ],
  "spot": [
    {
      "category": "9b785712700e540bd2cdf87a62588c7d19987c4da9d93c2a32d00188b90bc7ef",
      "symbol": "TEST-USD",
      "sell": { "price": 182.1, "satoshis": "50000000", "orderId": "6c1f...:0" },
      "buy": { "price": 183, "satoshis": "50000000", "orderId": "e40a...:0" },
      "spread": 0.9,
      "middle": 182.55,
      "last": { "deal": "buy", "price": 183, "atMs": 1798049100000 }
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `network` | On `chipnet` all coins are test coins, and the prices say nothing about the real market |
| `oracle`, `chainlink` | Dollars for one BCH from outside of this order book, and when they were set. `null` without one |
| `way` | Where Chainlink's price was read: `bnb-chain`, or `bitcoin-cash` while there is no fresh one on BNB Chain (mainnet only) |
| `sell`, `buy` | The best offer to take on each side, or `null` |
| `price`, `spread`, `middle` | In the currency of the series (`unitCode`), or in the dollar token (`category`, `symbol`), for one BCH. Where options are in two dollars, each has prices of its own, rounded to the smallest unit of the token: PUSD has 2 decimals, MUSD 6 |
| `satoshis` | So much BCH is on offer at this price or a better one |
| `premiumBps` | The premium in hundredths of a percent: of the size of a hedge contract, or of the BCH an option is for, there with the fee that it names |
| `place` | `offers`: an offer on the chain, which one signature takes. `auction`: an order that waits for the next round |
| `day`, `strike`, `expiry` | The day the options end (0:00 UTC) in unix seconds, and the fixed price and the end of the offer behind the price |
| `orderId`, `deal` | The spot order behind the price, and what whoever filled the last one did with BCH |
| `paused` | Only there while no such contract can start. It says why |
| `last` | Only there after a trade |

The page asks every 10 seconds. A server allows 600 requests a minute from one address unless whoever runs it sets another limit (`RATE_LIMIT_READ_PER_MIN`).

## Links to a filled-in form

Every price on the page is a link to the form that trades it. Another website can link to these forms too. Whoever opens one can still change everything, and nothing happens until they sign in their wallet.

| Link | Opens |
| --- | --- |
| `#options?kind=put&amount=0.05&days=7&strike=162&dollar=PUSD` | Buying options: `put` to sell BCH or `call` to buy it, how much BCH, for at least how many days, the price to point at, and the dollar where there are two |
| `#auction?tenor=7D&side=short&lots=5&premium=25` | An order for the auction: `1D`, `7D`, `30D` or `90D`, `short` to sell BCH or `long` to buy it, lots of 10 dollars, and the premium in hundredths of a percent |
| `#offers?tenor=7D&side=short&lots=5&premium=25` | The offers on the chain, with the ones at this premium marked |

The calculation is in [crates/optn-core/src/market.rs](../crates/optn-core/src/market.rs), and what counts as an offer in [crates/optn-server/src/market.rs](../crates/optn-server/src/market.rs).
