# The two contracts

OPTN Hedge has two contracts, and the difference that matters most is the oracle.

1. The **hedge contract** is settled by a price that an outside oracle signs.
2. The **option contract** has no oracle and no liquidation. The two sides swap coins at a price fixed on the first day, and after the last day anybody can pay out whoever forgot it. On chipnet our bot does.

| | 1. Hedge contract | 2. Option contract |
| --- | --- | --- |
| Uses an oracle | **Yes.** One signed price decides the payout | **No.** The contract never sees a price |
| Made for | Keeping the dollar value of BCH, or trading BCH with leverage | The same without an oracle, and the right to sell or buy BCH at a fixed price |
| Who locks coins | Both sides lock BCH | Only the writer: BCH, or a stablecoin token. The holder pays a premium once |
| How it ends | At maturity, at once when the price crosses a limit, or early when both sides sign | The holder swaps at the fixed price whenever they like. After the end anybody can swap for them and has to pay them, and on chipnet our bot does. What is worth nothing goes back to the writer |
| What you have to do at the end | Nothing. Anybody can send the signed price to the contract | Use the option if it has value. If you forget, anybody can do the swap for you and has to pay you for it. On chipnet our bot does, on mainnet nobody has to |
| Liquidation | Yes | None |
| The most you can lose | Everything you locked | Holder: the premium. Writer: what the swap costs compared with the market |
| If the oracle signs a wrong price | The payout is wrong and nobody can correct it | The contract does not change. Our bot goes by the same price, so use your right yourself before the end |
| If the oracle goes silent | Coins stay locked until both sides sign an early close. For a contract in dollars the page proposes Chainlink's price for that after ten minutes. Our bot does not sign one while the oracle is silent | The contract does not change. Our bot waits for a price, so use your right yourself before the end |
| If no bot is there | You can settle yourself, with the price the oracle signed | You have to use your right yourself before the end, or the writer gets the coins back 12 hours later |
| What you rely on | The oracle | The issuer of the stablecoin token. To be paid without doing anything, also a bot |
| OPTN fee | A share of the size, shown before you sign | The same rate, at most a tenth of the premium. The buyer pays it, and it is shown before they sign |
| Outside audit | Not yet. An outside analysis of the arithmetic of AnyHedge from 2020 is about an earlier version than ours | Not yet |
| Status | **Works on chipnet** | **Works on chipnet**, with a free test dollar |

## Why there are two

A dollar payout needs somebody to say what BCH is worth in dollars. A contract cannot find that out by itself, so contract 1 has to trust an oracle. Contract 2 avoids the question. Nobody has to agree on a price, because the two sides hand over the coins themselves.

It does not need a price at the end either. For 12 hours anybody may do the swap for the holder, and has to give the holder a share of the locked coins that starts at everything and falls slowly to nothing. The bot that is content with the least does it first, at the moment when that share is about what the right is worth. This is an auction with a falling price, and the contract never sees what BCH is worth.

Whoever does the swap has to know that, at their own risk. Our bot takes the dollar price of the oracle that contract 1 uses. If that price is missing it waits, and if it is wrong the holder may get too little. No oracle can take the right itself away: the holder can use it at any time before the end, without a bot and without a price.

This has a cost. Without an oracle a contract cannot pay out dollars that nobody brought. So the writer locks the full amount that may be delivered, and somebody has to have the dollars at the end.

## A hedge with either of them

Both contracts can keep the dollar value of BCH, and the page **Hedge** asks which one you want.

| | Settled by an oracle | Settled by the market |
| --- | --- | --- |
| What decides the payout | The price that the oracle signs | Whether somebody brings the dollars for the BCH |
| What the hedger gets | BCH worth the dollars | The dollars, as a token |
| When BCH falls to the limit | The contract ends at once, and the hedger has all BCH | One that can end early is sold for the dollars less 1% shortly before that. Otherwise nothing happens before the end, and then the hedger has all BCH, or the dollars if BCH came back |
| What the hedger relies on | The oracle | The issuer of the token |
| What the hedger locks | What they protect | More than that. The long side pays the difference back at once |

How the second one works is in [options.md](options.md#a-hedge-that-the-market-settles), and its early end in [market-hedge.md](market-hedge.md).

## What the order book decides

The order book brings two traders together and nothing else. It never decides a payout and never starts a liquidation, in either contract. The price in a book can be moved by whoever trades in it, and moving a small book costs less than the contracts it would close.

Its prices are still worth looking at. The page **Market** shows for every end date at which price you can sell or buy BCH with either contract, and how far apart the two are. See [market.md](market.md).

## 1. The hedge contract, settled by an oracle

This is AnyHedge v0.12. A hedger keeps the dollar value of their coins, and the other side takes the price risk with leverage. The oracle signs the BCH price about once a minute. The contract pays out on the first signed price at maturity, or earlier on the first one that crosses the low or the high limit.

- Every contract is tied to one oracle key from the day it opens. OPTN does not run that oracle, cannot change a price and does not refund a wrong one.
- A new contract starts only while the oracle and the Chainlink BCH/USD feed agree within 2%. If Chainlink cannot be read, new USD contracts pause. Contracts that are already open are not affected by this check: they settle on their own oracle only.
- A contract must end at least 3 days before the date up to which its oracle has promised to sign.

There are two ways to open one:

- **Auction:** placing an order costs nothing. After a match both traders sign one funding transaction.
- **On-chain offer:** you lock coins once with the terms you accept, and anybody can fill them. The covenant that holds the offer is ours and has not had an outside audit. See [onchain-offers.md](onchain-offers.md).

### Try contract 1 on chipnet

Chipnet coins are free and worth nothing.

1. Start the site on your own computer with the one-line command in the [README](../README.md#server-deployment-docker-compose), or open a chipnet deployment somebody runs for you.
2. Set Paytaca or Selene to chipnet and get coins from a chipnet faucet, for example [tbch.googol.cash](https://tbch.googol.cash).
3. Connect the wallet, open the Auction or the On-chain offers page and choose a series that lasts 1 day.
4. The other side has to come from somebody. The public demo runs a small market maker bot that quotes both sides. On your own machine use a second wallet, or [run that bot](../README.md#3-with-a-bot) yourself.
5. Watch it on the Contracts page. It pays out by itself after a day, or earlier when you both sign an early close.

## 2. The option contract, without an oracle

An option is the right, not the duty, to swap at a fixed price (the strike) until a fixed date. There are two kinds:

- **Right to sell BCH.** The writer locks stablecoins. Example: BCH is at 400 dollars and you pay a small premium for the right to sell 1 BCH for 380 dollars in stablecoins during the next 7 days. If BCH falls to 300, you hand over 1 BCH and take the 380. If it rises, you do nothing and have lost only the premium.
- **Right to buy BCH.** The writer locks BCH. Example: you pay a premium for the right to buy 1 BCH for 420 dollars in stablecoins. If BCH rises to 500, you hand over 420 and take the coin.

What the contract fixes:

- The holder can swap at any time before the end, in one transaction, without asking anybody.
- For 12 hours after the end anybody can do it for them, and has to pay them the share above. We run a bot for it on chipnet, and anybody can run another.
- After those 12 hours anybody can send the coins back to the writer, and to nobody else. The writer keeps the premium in every case.
- No price enters the contract, so there is nothing to liquidate and no price to get wrong.
- Nobody can force a bot to be there, to know the right price or to have enough coins. Ours pays out a limited amount of BCH a day, and others can use that up first. If a lot is at stake, use the right yourself before the end.
- The network measures time up to an hour or so late, and the contract follows that clock.
- The dollars are tokens. If their issuer fails, the contract still swaps, but for tokens that are worth less.

### Try contract 2 on chipnet

You need a chipnet wallet with a little chipnet BCH, as for contract 1. The dollars are TEST-USD, a free token that is worth nothing.

1. Connect the wallet and open the page **Options (no oracle)**. The address of the site with `#options` at the end leads straight to it.
2. Press **Get TEST-USD**. Each time you get 10,000 TEST-USD. You need them to use a right to buy, and to write a right to sell.
3. Under **Buy**, say how much BCH you want to protect and for how many days, and press **Buy** at the price you like. The page picks cheap offers that together cover it, and one signature buys them all. They appear under **My options**. On the public demo a bot keeps offers there for about 1, 7 and 30 days.
4. Press **Use now**, and the swap happens in one transaction. That also works when it does not pay off, so you can try it right away. The page tells you which of the two is the case.
5. Or do nothing. If the right is worth something at the end, a bot normally pays you out within about half a day. On your own machine you have to [run that bot](../README.md#3-with-a-bot) yourself.
6. Write options yourself: choose which side you lock, the price, the premium and when they end. To play the buyer as well, open the page in a second browser with a second wallet. Until somebody buys them, you can take them back.

To watch a payout on the same day, write a right to sell at ten times the market price, on offer for 1 hour and ending 3 hours from now, and buy it with the second wallet: enter 0 days there. The bot pays the holder within the first hour after the end, and the clock of the network may add another one.

**What to expect:** the contract is new and has had no outside audit, so it is on offer on chipnet, and off on mainnet until whoever runs the server names a dollar token. The format, the limits and the API are in [options.md](options.md).

## Experimental chipnet-only contract: Delphi hedge

There is also a separate, unaudited chipnet-only experiment that reads BCH/USD prices directly from an on-chain Delphi v2 token commitment instead of an off-chain oracle signature. It is disabled and refused on mainnet; see [delphi-hedge.md](delphi-hedge.md).
