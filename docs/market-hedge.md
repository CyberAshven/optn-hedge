# A hedge that the market settles, with a way out before its end

A hedge without an oracle is the right to buy BCH, sold to somebody who expects a rise ([options.md](options.md#a-hedge-that-the-market-settles)). It is safe as long as the BCH in it are worth more than its dollars. When BCH falls through that limit before the end, the hedge holds less than it promises, and the hedger can only wait.

A hedge that can end early has an answer to that. While its BCH are still worth a little more than the dollars, an auction gives them to whoever brings the dollars. The hedger has dollars before the fall goes on.

The contract is [contracts/market_hedge.cash](../contracts/market_hedge.cash), and the functions for it are in [crates/optn-core/src/option.rs](../crates/optn-core/src/option.rs) next to those of options. It is the contract of an option with one more state. Options and hedges that cannot end early stay in [contracts/option.cash](../contracts/option.cash).

**The contract has not had an outside audit.** It goes with the options: on for chipnet, and off on mainnet until whoever runs the server names a dollar token (`OPTION_DOLLAR`).

## How it ends early

| Step | Who | When | What happens |
| --- | --- | --- | --- |
| Start | The hedger, or the key that watches | The coin has rested for 6 hours, also after the purchase | The coin moves into the same script, now with an auction on |
| Settle | Anybody | For 9 hours from then on | They bring the early dollars to the hedger, leave the long side its share and keep the rest |
| Back to rest | Anybody | Nobody has settled it in those 9 hours | The coin moves back. The next auction can start after 6 hours |

- **The early dollars** are 1% less than those of the hedge. That 1% goes to the long side and to whoever settles.
- **The share of the long side** is all of the BCH for the first 2 hours. Then it falls in steps of 512 seconds, `share = BCH × ((126 - age in steps) / 112)⁸`, to 1% of the BCH after 9 hours. Whoever is content with the least takes it first, at about what the BCH are worth above the dollars. So nobody tells the contract a price.
- **The long side** can also pay the early dollars itself at any moment of the auction and take all BCH. In the first 2 hours there is nothing in it for anybody else.
- **Whoever starts an auction** pays the miners for it, about 1,320 sats. The coin stays whole. The way back and the way home may take up to 1,150 sats each out of the coin.
- **The last start** is 10 hours and 14 minutes before the end of the hedge, so that the auction is over by then. Our server and our bot start none later. The contract itself cannot see that.
- **After its end** the hedge goes on like every other, in an auction or not: 12 hours in which anybody can settle it for the full dollars, and then it goes home.

An example with BCH at 200 dollars: 1 BCH is hedged at 200 dollars down to a fall of 20%, so 1.25 BCH are in the contract. At 172.80 dollars they are worth 216, which is 8% more than the dollars, and the auction starts. Somebody brings 198 dollars. About 18 dollars in BCH are left for the long side and for them.

## Who watches

An auction has to start in time, and the hedger may be asleep. So the offer names a key that may start it as well. That key can do nothing else: it cannot move coins anywhere, and it can start an auction only at the dollars that the hedger agreed to when they made the offer. The hedger can start one at any time and for fewer dollars, which is how they get out when BCH is below the limit already.

`HEDGE_WATCH_PUBKEY` is the key that a site names in the hedges made on it. The bot ([crates/optn-mm](../crates/optn-mm/README.md#hedges-that-it-watches)) does the work for every hedge that names its own key. It starts an auction when the BCH are worth 8% more than the dollars or less. It leaves it when they are worth less than 1% more than the early dollars, because then nobody would bring those. Without the setting only the hedger can start one.

## The clock is the age of the coin

A script can see that a time has passed, and never that it has not. Whoever starts an auction and names its beginning could say that it was three hours ago, and take the BCH for next to nothing. So the start moves the coin, and the time since then is the age of that coin ([BIP 68](https://github.com/bitcoin/bips/blob/master/bip-0068.mediawiki)). The network holds back every transaction that claims more than that. Who claims less only gives the long side more.

The age counts in steps of 512 seconds from the median time of the blocks before the one that holds the coin. So the share falls in steps, and it does not fall before the start is in a block.

Whoever is fastest takes the first step that is worth it, and keeps what the share lacks there of what the long side is due. That is why the steps are small: in the simulation below it is at most 7% of what is due when the share begins to fall, and 12% at the end.

## What it costs, and what it brings

Every hedge that could have begun every 3 hours in 16 months, with 5-minute prices, while BCH fell from 543 to 184 dollars. Before is a hedge without the early end, after is one with it:

| Hedge | Hedger ends below 97% of the dollars | Mean loss of the hedger | Worst 1 in 100 |
| --- | --- | --- | --- |
| 10% down, 7 days | 10.7%, after: 0.2% | 0.99%, after: 0.78% | 17.8%, after: 1.0% |
| 10% down, 30 days | 31.7%, after: 0.2% | 5.60%, after: 0.96% | 48.1%, after: 1.0% |
| 25% down, 30 days | 10.0%, after: 0.1% | 2.17%, after: 0.41% | 37.7%, after: 1.0% |

It is a simulation: it assumes that somebody settles as soon as that pays.

- **Many of them end early**, also some after which BCH comes back: 74% of those with 10% for 7 days, 93% of those with 10% for 30 days, and 38% of those with 25% for 30 days. The hedger has dollars then and can hedge again.
- **An auction takes about six and a half hours** from its start until somebody settles it. Of all auctions 1% to 3% fail.
- **The long side keeps** 82% to 83% of what the BCH are worth above the dollars then, and whoever settles has the rest. It keeps everything when it pays the early dollars itself.
- **The premium is simpler.** The hedger can end it at any moment, so the long side must not pay for the time that is left. What it pays is what the BCH are worth above the dollars now, and the page suggests nothing else. Our bot pays no more than that either.

## What it cannot guarantee

- **That somebody settles.** When BCH falls by more than 8% within hours, or nobody is there, the auction fails and the hedge goes on below its limit.
- **A fair share at a quiet hour.** When nobody else is awake, whoever starts an auction can take the BCH for 1% of them at its end. Whoever takes the long side should let a bot run, or look at it every 2 hours.
- **The way back.** An auction that nobody took stays open for 1% of the BCH until somebody brings it back to rest. The server does that as soon as the network allows it, and anybody else can.
- Everything that [options.md](options.md#what-it-cannot-guarantee) says about options.

## For software

The terms of an option have one more part: `"early": { "tokens", "watchPubkey", "running" }`. `tokens` are the early dollars, `watchPubkey` is left out when nobody watches, and `running` is the strike of the auction that is on, or `"0"`. At least 1,000,000 sats have to be in such a hedge.

One transaction that starts an auction or brings a coin back spends the coin in input `i` and makes the next one in output `2i`, like every other transaction of an option. The redeem script begins with the key of the holder (empty while on offer) and eight bytes with `running`, little endian. All the rest of it stays the same in every state.

The announcement is that of an option with another tag, `OMH1`, and 41 bytes more: the early dollars (8 bytes, little endian) and the key that watches (33 bytes, zeros for none).

The server lists them with the options:

- `watchPubkey` in the answer of `/api/v1/options` is the key that hedges made on this site should name, or `null`.
- `?status=bought&watchedBy=<key>` lists what that key may have to start.
- `?status=bought&ended=true` lists running auctions as well as options that are over.
- `agedFrom` of an option is the time from which the age of its coin counts, once that is in a block. Its age in steps is `(medianTimePast - agedFrom) / 512`, rounded down.
- `earlierCoins` has the coins it was in before, and `earlyStrike` what the hedger got when it ended in an auction.
- The transaction that starts an auction goes to `/api/v1/options/submit`.
