# The two contracts

OPTN Hedge has two contracts, and the difference that matters most is the oracle.

1. The **hedge contract** is settled by a price that an outside oracle signs.
2. The **option contract** has no oracle and no liquidation. The two sides swap coins at a price fixed on the first day.

| | 1. Hedge contract | 2. Option contract |
| --- | --- | --- |
| Uses an oracle | **Yes.** One signed price decides the payout | **No.** The contract never sees a price |
| Made for | Keeping the dollar value of BCH, or trading BCH with leverage | The right to sell or buy BCH at a fixed price, or a premium for giving that right |
| Who locks coins | Both sides lock BCH | Only the writer: BCH, or a stablecoin token. The holder pays a premium once |
| How it ends | At maturity, at once when the price crosses a limit, or early when both sides sign | The holder swaps at the fixed price, or does nothing and the writer gets the coins back |
| Liquidation | Yes | None |
| The most you can lose | Everything you locked | Holder: the premium. Writer: what the swap costs compared with the market |
| If the oracle signs a wrong price | The payout is wrong and nobody can correct it | Nothing changes |
| If the oracle goes silent | Coins stay locked until both sides sign an early close | Nothing changes |
| What you rely on | The oracle | The issuer of the stablecoin token |
| OPTN fee | A share of the size, shown before you sign | None in this version |
| Outside audit | AnyHedge has one. Our on-chain offers do not | Not yet |
| Status | **Works on chipnet** | **Works on chipnet**, with a free test dollar |

## Why there are two

A dollar payout needs somebody to say what BCH is worth in dollars. A contract cannot find that out by itself, so contract 1 has to trust an oracle. Contract 2 avoids the question. Nobody has to agree on a price, because the two sides hand over the coins themselves.

This has a cost. Without an oracle there is no contract in which both sides lock only BCH and one of them ends up with a fixed number of dollars. Somebody has to lock the full amount that may be delivered.

## What the order book decides

The order book brings two traders together and nothing else. It never decides a payout and never starts a liquidation, in either contract. The price in a book can be moved by whoever trades in it, and moving a small book costs less than the contracts it would close.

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
4. The other side has to come from somebody. The public demo runs a small market maker bot that quotes both sides. On your own machine use a second wallet.
5. Watch it on the Contracts page. It pays out by itself after a day, or earlier when you both sign an early close.

## 2. The option contract, without an oracle

An option is the right, not the duty, to swap at a fixed price (the strike) until a fixed date. There are two kinds:

- **Right to sell BCH.** The writer locks stablecoins. Example: BCH is at 400 dollars and you pay a small premium for the right to sell 1 BCH for 380 dollars in stablecoins during the next 7 days. If BCH falls to 300, you hand over 1 BCH and take the 380. If it rises, you do nothing and have lost only the premium.
- **Right to buy BCH.** The writer locks BCH. Example: you pay a premium for the right to buy 1 BCH for 420 dollars in stablecoins. If BCH rises to 500, you hand over 420 and take the coin.

What the contract fixes:

- The holder can swap at any time before the end, in one transaction, without asking anybody.
- After the end anybody can send the coins back to the writer, and to nobody else. The writer keeps the premium.
- No price enters the contract, so there is nothing to liquidate and no price to get wrong.
- The holder decides. The contract does not swap by itself, so a holder who forgets loses the right.
- A script can say "not before" but not "not after". The holder can still swap after the end until the coins have gone back to the writer. The network measures time about an hour late, so the server can send them back an hour or more after the end.
- The dollars are tokens. If their issuer fails, the contract still swaps, but for tokens that are worth less.

### Try contract 2 on chipnet

You need a chipnet wallet with a little chipnet BCH, as for contract 1. The dollars are TEST-USD, a free token that is worth nothing.

1. Connect the wallet and open the page **Options (no oracle)**. The address of the site with `#options` at the end leads straight to it.
2. Press **Get test dollars**. Each time you get 10,000 TEST-USD.
3. Buy a right that is on offer. The premium is paid at once, and the option appears under **My options**.
4. Press **Use it** before the end, and the swap happens in one transaction. That also works when it does not pay off, so you can try it right away. The page tells you which of the two is the case.
5. Write an option yourself: choose which side you lock, the price, the premium and how long it runs. To play the buyer as well, open the page in a second browser with a second wallet. Until somebody buys it, you can take it back.
6. Do nothing with an option until it ends. The coins go back to the writer by themselves, an hour or more after the end.

**What to expect:** the contract is new and has had no outside audit, so it is offered on chipnet only. Before mainnet it needs that audit and a choice of dollar tokens. The format, the limits and the API are in [options.md](options.md).
