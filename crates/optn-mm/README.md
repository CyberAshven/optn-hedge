# optn-mm

Reference market maker for OPTN Hedge. It keeps one short and one long order open in each configured series, priced `mid ± half_spread` basis points, each backed by one of its own coins. When an order is matched it commits that coin to the contract's funding and signs its inputs, so its fills fund without a person. It also takes on-chain offers whose premium is at least as good as its own quote, and pays out options that have ended, so that a holder has nothing to do. If you ask for it, it keeps options, offers on the chain and offers with free terms in the order books as well, agrees to end a contract early, and gives test coins to newcomers. It is an ordinary trader with its own key: it never holds anyone else's funds.

```bash
cargo build --release --locked -p optn-mm
export MM_WIF_FILE=/path/to/mm-wallet.json   # bare WIF, or JSON with a "wif" field
export OPTN_API_URL=http://127.0.0.1:8080    # http:// only: run it next to the server
optn-mm address    # funding address and public key
optn-mm once       # one pass of everything
optn-mm run        # loop
```

| Variable | Default | Meaning |
| --- | --- | --- |
| `MM_NETWORK` | `chipnet` | `mainnet` or `chipnet` |
| `MM_SERIES` | `USD-HEDGE-1D,USD-LONG_2X-1D` | Series to quote |
| `MM_LOTS` | `1` | Lots per quote |
| `MM_MID_BPS` | `0` | Mid premium; positive means the short pays the long |
| `MM_HALF_SPREAD_BPS` | `25` | Distance of each quote from mid; the bot earns this on each fill |
| `MM_TAKE_LOTS` | `MM_LOTS` | Most lots to take from one on-chain offer; `0` takes none |
| `MM_MAX_FEE_BPS` | `100` | Largest settlement fee the bot accepts in a prepared take |
| `MM_SETTLE_MARGIN_BPS` | `50` | What settling an ended option has to earn, as a part of its strike; `none` settles none |
| `MM_SETTLE_DAILY_SATS` | `100000000` | Most BCH to pay for the strikes of ended options in 24 hours, in sats |
| `MM_OPTION_DAYS` | none | Options to keep on offer: for how many days they run at least, for example `1,7,30`. Each number makes one end date. With none, the bot takes back what it has on offer |
| `MM_OPTION_SATS` | `1000000` | BCH that one option is about, in sats |
| `MM_OPTION_LOTS` | `5` | Equal options at each price, 20 at most |
| `MM_OPTION_PRICES` | `3` | Prices for selling and as many for buying at each end date, 20 at most |
| `MM_OPTION_VOLATILITY` | `70` | How far BCH moves in a year, in percent. The more it moves, the more an option is worth |
| `MM_OPTION_MARGIN_BPS` | `100` | What the bot asks above that worth, as a part of the BCH: 50 at least, and 2,000 sats for each option at least |
| `MM_OPTION_MAX_SATS` | `100000000` | Most BCH that its rights to sell are about, and the same again for its rights to buy. At most 1,000 options of each kind |
| `MM_ONCHAIN_SERIES` | none | Series in which the bot keeps an on-chain offer on each side. With none, it takes back those it has |
| `MM_ONCHAIN_LOTS` | `MM_LOTS` | Lots of each of these offers |
| `MM_DIRECT_HOURS` | none | Contracts with free terms: for how many hours they run, for example `2,24,168`. For each number the bot offers one to those who protect a balance and one to those who expect a rise. It then takes the offers of others too |
| `MM_DIRECT_BCH` | `0.1` | What the bot puts up in each of its offers with free terms, in BCH |
| `MM_DIRECT_PREMIUM_BPS` | `MM_HALF_SPREAD_BPS` | What the other side pays the bot for such a contract, as a part of what the maker puts up. It takes offers that give it as much |
| `MM_DIRECT_MAX_SATS` | `100000000` | Most sats that the bot puts into one contract with free terms |
| `MM_EARLY_CLOSE_BPS` | `none` | Ends a contract early when the other side proposes that and the bot gets what the contract is worth to it now, less this much; `none` ends none |
| `MM_SPARE_COINS` | `3` | Coins of the size of a quote to have ready besides those in use; `0` leaves all coins as they are |
| `MM_TEST_COINS_SATS` | `0` | Test coins for each address that asks the server for some, in sats. Not on mainnet |
| `MM_TEST_COINS_DAILY_SATS` | `2000000000` | Most test coins to give away in 24 hours, in sats |
| `MM_POLL_SECONDS` | `5` | Funding check interval (must be well under the server's signing window) |
| `MM_REQUOTE_SECONDS` | `30` | How often quotes and options are looked at |

Coins: each open quote reserves one coin that covers the order (`/api/v1/series/:id/required-funds`), and so does each offer on the chain. The bot splits large coins and merges small ones, so that it has one for each of them that is missing and `MM_SPARE_COINS` more. When several people fill one order, each gets a contract: the first one gets the coin of the order, and the others get spare ones. A partly filled order is cancelled and re-quoted with a fresh coin. Add the bot's IP to `RATE_LIMIT_EXEMPT_IPS` on the server.

Its own offers on the chain stand for up to twelve hours and can be filled at prices up to 5% away from the one they were made at. The bot takes one back and makes a new one when it ends within two hours, when more than half of it is filled, or when the price has moved by more than 3%. If you switch the bot off, the server sends each offer home at its end.

Free terms: neither making nor taking such an offer costs anything or needs a signature. So the bot names its coins only after the other side has named theirs, has at most five such contracts waiting, and puts up at most five times what the other side does. It keeps an offer in the book only while it has the coins for it. The contract comes from the server, and the bot rebuilds it from the terms before it signs.

Ending early: the bot compares what the proposal pays it with what the contract would pay it at the last signed price. That price is up to a minute old, and whoever proposes knows the newest one, so with real money leave this off or accept that the bot loses a little each time.

Test coins: the server keeps a queue of addresses, and the bot pays all of them in one transaction, each with four coins, because each order needs a coin of its own. When the coins for a day are gone it stops asking, and the page tells people that there are none.

Taking on-chain offers: the server prepares the transaction, and the bot builds the same transaction itself (`optn-core`, `src/checks.rs`). It signs only when the two are identical, the offer really has the terms of its series (oracle key, lot size, liquidation prices, duration), the start price was signed in the last 5 minutes and is within 1% of the current one, and the cost is within `MM_MAX_FEE_BPS`. The covenant itself refuses a price the oracle did not sign.

Ended options: when an option is over, anybody may do the swap for its holder and keep what is above the holder's share. That share starts at everything and falls to nothing within twelve hours ([`contracts/option.cash`](../../contracts/option.cash)). The bot settles as soon as it can afford the share, and pays the holder the whole gain at the current price, less its margin (`MM_SETTLE_MARGIN_BPS` of the strike) and its costs (2,000 sats, or more if it has to pay with many small coins). An option that is worth nothing at the end is left alone. Those worth most come first, five in a round, and one that fails is tried again after ten minutes. Anybody can run a second bot like it, and the faster and cheaper of the two settles.

The contract knows no price, but this bot goes by one: the signed price of the dollar series. Without one from the last ten minutes it settles nothing.

It pays with BCH for puts and with dollar tokens for calls, from coins that no quote and no matched contract of it needs, the largest first. `MM_SETTLE_DAILY_SATS` limits the BCH. With real dollars a settlement is a trade at the market price, and the limit says how much BCH the bot turns into dollars in a day. On chipnet it is what protects the bot: test dollars are free, so anybody can lock some of them, ask for a lot of BCH and let the bot pay. There the bot also fetches the dollars it needs itself. The strike of a put that the bot wrote itself comes back to it and does not count. The bot counts from its start, so a restart begins a new day.

## Options on offer

With `MM_OPTION_DAYS` the bot writes options ([`contracts/option.cash`](../../contracts/option.cash)): rights to sell BCH and rights to buy it, so that the market for them has two sides.

- **Prices and dates.** The first price is the nearest round one at which the right is worth something now, and the others are farther away. While BCH costs 182.55 dollars that is 185, 180 and 175 for selling, and 180, 185 and 190 for buying. All of them end at 12:00 UTC, and those that run for a week or longer on a Friday. The page suggests the same prices and dates to everybody who writes an option by hand, so the offers of many writers can be compared, and bought together.
- **Premium.** What the right is about worth by the formula of Black and Scholes with `MM_OPTION_VOLATILITY`, and `MM_OPTION_MARGIN_BPS` on top. That counts the twelve hours after the end, in which the holder can still use the right, and the satoshis that the dollars sit on. The price of now is the signed one of the dollar series.
- **When BCH moves.** An offer stays while it earns between half of the margin and twice the margin. Otherwise a new one takes its place in the same transaction. Offers stand for six hours at most and are written anew 90 minutes before that. If the last signed price is older than ten minutes, or none has come within ten minutes after its start, the bot takes all of them back.
- **Limit.** `MM_OPTION_MAX_SATS` counts what is on offer, what is sold, and what was used within a day after it was written. Only options that the bot signed itself count. Anybody can write one in its name, which costs the bot nothing.
- **Coins.** Rights to buy lock BCH, and rights to sell lock dollar tokens, from coins that no quote needs. With the defaults and `1,7,30` that is 0.45 BCH and about 80 dollars at first. When BCH moves, offers at older prices stay for as long as they are good, so it can become about 0.75 BCH and 135 dollars. Sold ones come on top, up to the limit. On chipnet the bot fetches the dollars itself.
- **Its server.** The bot asks its server which of its options are on offer, sold or used, so that has to be your own, or one you trust. It remembers what it has signed since it started. If an answer gets lost, or the server goes back to an older database, it tells the server again and writes nothing new until that is clear. After a restart it only knows what the server lists. If the two have lost their data together, the ids of its transactions are in its log: list each one again with `POST /api/v1/options` and `{ "txid": "..." }`.
- **Switching it off.** Empty `MM_OPTION_DAYS` and restart the bot. It takes back everything that nobody has bought, and what is sold stays as it is. If you only stop the bot, the server sends each offer home at its end, within six hours. If you stop both, nobody does. The contract itself does not know when an offer ends, so until somebody sends it home, anybody can buy it at the old premium.

**What it can lose.** The premium is all that a writer earns. When BCH moves far, a sold option costs the bot everything the swap gains for the holder, and nothing limits that but the coins it locked. The bot does not protect itself against this with other trades. It also looks at the price only every `MM_REQUOTE_SECONDS`, so somebody who is faster can buy what has just become too cheap. Start with a low limit.

**What it costs.** Miners get about 700 sats for each option that takes the place of another. With the defaults and `1,7,30` that adds up to about 0.0035 BCH a day while the price stands still, and about 0.006 BCH when it moves a lot, whether anybody buys or not. Fewer days, prices or lots cost less.

## Checks before it signs

Matched orders: before the bot commits a coin or signs, it checks its own signature on the order the server matched, that the contract has the terms of the order's series, starts at a price the oracle signed that is within 1% of the current one, is no larger than the order and pays out to the bot's key, and that the funding transaction puts the exact amount into that contract and costs the bot no more than the order allows. If anything differs it signs nothing and says so in the log.

Keys, signatures, scripts and amounts come from `optn-core`, which is tested byte for byte against libauth and the TypeScript code (`crates/optn-core/tests`).

Dependency note: `ecdsa` 0.17.1 was 3 days old when added (2026-12-12). It is the only non-yanked 0.17 release (0.17.0 was yanked for a P-521 issue that 0.17.1 fixes), it was published by the RustCrypto release workflow, and its `src/` matched the `ecdsa/v0.17.1` tag on GitHub file for file.
