# Chipnet demo

A public test deployment on BCH chipnet (test coins, no real value): the server, a relay for the oracle prices, the web app and the reference market maker (`crates/optn-mm`), each in a locked-down container (read-only filesystem, no Linux capabilities, non-root where the image allows, memory, CPU and process limits). Their network leads nowhere. Only the container `gate` is also in a normal one: it lets visitors in on `127.0.0.1`, and it lets the server reach the chain, the public oracle relay, two price feeds and six Nostr relays, which [gate.conf](gate.conf) lists. So even somebody who breaks into the server finds neither the computer it runs on nor the other devices there, except for one port of your own Fulcrum and of your own node if you name them.

The page is not part of this repository. Every `docker compose` command below needs `export PAGE_DIR=/abs/path/website`, a checkout of it. Without one, take the service `web` out of [compose.yml](compose.yml) and let your own page use the API.

1. Create `deploy/chipnet-demo/.env` (never commit it):

   ```bash
   DEMO_FEE_ADDRESS=bchtest:...        # chipnet address that receives the settlement fee
   DEMO_DATA_DIR=/abs/path/demo-data   # owned by uid 1000, which the server runs as
   MM_WALLET_FILE=/abs/path/mm-wallet.json   # bot key: bare WIF or JSON with "wif"; mode 600
   OWN_FULCRUM_IP=192.168.1.20         # optional: a chipnet Fulcrum of your own, port 50001; the public ones stand in for it
   OWN_NODE_IP=192.168.1.20            # optional: a chipnet node of your own, port 48333; it gets payouts that no Fulcrum takes
   TERMS_KEY_FILE=/abs/path/terms-key  # optional: copies the terms of contracts to Nostr relays, see docs/terms-copies.md; owned by uid 1000, mode 600
   HEDGE_WATCH_PUBKEY=02...            # the public key of the bot (`optn-mm address`): it ends hedges early; update.sh asks the bot itself
   DELPHI_FEED_WIF_FILE=/abs/path/delphi-feed.json  # optional: chipnet Delphi feed key, owned by uid 1000, mode 600; see docs/delphi-hedge.md
   DELPHI_TEST_FEED_CATEGORY=...       # with the pubkey and the key file, turns the experimental Delphi tab on
   DELPHI_TEST_FEED_PUBKEY=...
   ```

2. Send the bot's address (`optn-mm address`) some chipnet coins, in one payment or in many: it splits and merges them itself. With the settings of `compose.yml` it needs about 1.5 tBCH for its quotes and its offers on the chain, 1 tBCH for the options (`MM_OPTION_MAX_SATS`), 0.3 tBCH a day for those of others that have ended (`MM_SETTLE_DAILY_SATS`), and 0.5 tBCH for each visitor who asks for test coins (`MM_TEST_COINS_SATS`, up to 20 tBCH a day). `update.sh` sets more: five lots in each of the sixteen series, in the auction and on the chain, which takes about 20 tBCH. It fetches test dollars itself. An empty `MM_OPTION_DAYS=`, `MM_ONCHAIN_SERIES=` or `MM_DIRECT_HOURS=` in `.env` switches that part off, and the bot takes back what it has on offer there.
3. `docker compose -f deploy/chipnet-demo/compose.yml up -d --build`. With the three Delphi settings above, add `--profile delphi` so the feed updater runs. `update.sh` reads those three from its environment, or from this `.env` when the environment leaves them empty, including a trailing comment on the line, and turns the tab and the updater on together only when the key file and both public settings are present. If they are later missing, it stops the updater.
4. Publish it over HTTPS, for example with Tailscale Funnel (anyone can open the link; no Tailscale account needed to visit):

   ```bash
   tailscale funnel --bg --https=8443 http://127.0.0.1:18100
   tailscale funnel --https=8443 off     # take it down
   ```

Testers need a chipnet wallet that supports WizardConnect (Paytaca or Selene in chipnet mode). The page gives them coins.

## The page on another host

The page does not have to come from this computer. Built with `VITE_SERVER_URL=https://host.example:8443`, it works from any other web server and uses the server at the address from step 4.

[pages.yml](../../.github/workflows/pages.yml) puts the page for testers on GitHub Pages. It takes the finished files from the branch `tester-page` and puts in the address, which is in the repository secret `DEMO_SERVER_URL`, for example `https://host.example:8443` without a slash at the end. So it stands in no file here and in no public log. Publish the page again after each update of the demo, so that it fits the server.

While the demo is away, the page says so and keeps trying.

### The switch to mainnet

The menu at the top of the page switches between chipnet and mainnet. Each network has a server of its own, so orders, prices, coins and paired wallets never mix. [deploy/mainnet](../mainnet/README.md) describes the one for mainnet. Say where it is, and the page finds it there as soon as it runs. Until then the page says that mainnet is not open yet:

```bash
MAINNET_SERVER_URL=https://host.example:10000   # in deploy/chipnet-demo/.env, for the page of this demo

gh secret set MAINNET_SERVER_URL                # for the page on GitHub Pages
gh workflow run pages.yml
```

## Update it, and go back

The update scripts are for a checkout of the website with this repository in its folder `open`. They find `PAGE_DIR` by themselves, and the versions are commits of the website. The `.env` from above has to be in `open/deploy/chipnet-demo/` there.

```bash
deploy/chipnet-demo/update.sh              # the newest main
deploy/chipnet-demo/update.sh 1a2b3c4      # the version of that commit, for going back
```

Both build the version if this computer does not have it yet, copy the database to `~/optn-hedge-backups`, and start the version with the settings of its own commit. The site is away for a few seconds. Contracts and offers stay, because the database stays.

A newer server changes the database when its format has changed, and an older one then refuses it. The script says so, and the site is away until you choose one of these:

- `update.sh` puts the newer version back.
- `update.sh 1a2b3c4 ~/optn-hedge-backups/<date>-before-<commit>` starts the older one with the copy from before the change. The site then no longer knows what was opened after that copy, and does not pay it out unless `TERMS_KEY_FILE` is set, in which case it recovers funded contracts from their Nostr copies automatically, within the limits described in [docs/terms-copies.md](../../docs/terms-copies.md). The script copies the newer database first, so `update.sh main <that copy>` brings it all back.

The script can keep a second site up to date as well, for example one for the local network. How that is set up is written at its top. That site does not read the `.env` from above, so name a Fulcrum and a node of your own to both of them with `OWN_FULCRUM_IP=192.168.1.20 OWN_NODE_IP=192.168.1.20 deploy/chipnet-demo/update.sh`.
