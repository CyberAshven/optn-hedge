# Live tests on chipnet

These scripts use a running site as people do, with real transactions on chipnet, where coins are worth nothing. They show what unit tests cannot: that wallet, page, server, bot and chain work together.

| Script | What it does |
| --- | --- |
| `scenarios.mts [names]` | Every kind of trade from its start to its payout, with many wallets at the same time and without a browser. Writes what happened to `scenarios.json` |
| `hedge-bot.mts` | Contract 1 through the auction, with the bot on the other side. The server pays it out a day later |
| `hedge-offer.mts` | Contract 1 through an offer on the chain, between two wallets that also end it early together |
| `settlement.mts <contract>` | Checks on the chain how a contract 1 was paid out: the block, the signed prices and both amounts |
| `options.mts` | Contract 2, both kinds: write, buy, use and take back, between two wallets |
| `options-bot.mts` | Contract 2 with the bot: buys two rights, uses one, and leaves the other for the bot to pay out |
| `options-take-back.mts [wallet]` | Takes back the options of a wallet that nobody has bought |
| `coins.mts [wallet=BCH ...]` | Shows what the test wallets hold, or pays them |
| `shot.mts '#market' [widths]` | Takes pictures of a page at several widths |

`hedge-bot.mts`, `hedge-offer.mts` and `options.mts` open a browser without a window for each wallet. The wallet pairs with the page over the public WizardConnect relay and signs like one on a phone. Each of them takes between one and four minutes, most of it waiting for a price of the oracle or for the request limit of the server. If something goes wrong, they end with an error and leave a picture of the page.

## Start one

You need a site ([the demo](../../deploy/chipnet-demo/README.md), or `docker compose` with `BCH_NETWORK=chipnet`), Chromium, and the core of the page:

```bash
npm ci --ignore-scripts
npm run build:core        # again after every change of crates/optn-core
SITE=http://127.0.0.1:8088 npm run chipnet scripts/chipnet/options.mts
```

| Setting | Default |
| --- | --- |
| `SITE` | `http://127.0.0.1:18100`, the demo. With `http://optn.test:18100` the browser sees the site as a visitor without HTTPS does |
| `CHROME` | `chromium`. The name or the path of a browser that is made from Chromium |
| `WIDTH` | `1280`, of the browser window |
| `OUT` | `/tmp/optn-hedge-chipnet`, for the pictures |
| `ELECTRUM` | `chipnet.imaginary.cash:50001`, a server that answers without TLS |
| `CHIPNET_KEYS` | `~/.optn-hedge-chipnet`, for the keys |
| `RUN` | nothing. A word in the names of the wallets of `scenarios.mts`: two runs at the same time need different wallets |

## Wallets

The scripts use the wallets `a`, `b` and `c`, and `scenarios.mts` pays its own from the pot and puts back what is left. The first start makes them, as `e2e-a.json` and so on in the folder for the keys, which is not a part of this repository. Never put a key with real coins there.

Then they need coins, about 0.3 tBCH each. `coins.mts` shows their addresses, and a faucet for chipnet gives some. If you have more, keep them in a wallet of its own, the pot, with its key in `test-wallet.json` in the same folder: `{ "wif": "c..." }`. `coins.mts a=0.3 b=0.3 c=0.3` pays the others from there.
