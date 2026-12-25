# Chipnet demo

A public test deployment on BCH chipnet (test coins, no real value): the server, a relay for the oracle prices, the web app and the reference market maker (`crates/optn-mm`), each in a locked-down container (read-only filesystem, no Linux capabilities, non-root where the image allows, memory, CPU and process limits). Their network leads nowhere. Only the container `gate` is also in a normal one: it lets visitors in on `127.0.0.1`, and it lets the server reach the chain, the public oracle relay and two price feeds, which [gate.conf](gate.conf) lists. So even somebody who breaks into the server finds neither the computer it runs on nor the other devices there, except for the port of your own Fulcrum if you name one.

1. Create `deploy/chipnet-demo/.env` (never commit it):

   ```bash
   DEMO_FEE_ADDRESS=bchtest:...        # chipnet address that receives the settlement fee
   DEMO_DATA_DIR=/abs/path/demo-data   # owned by uid 1000, which the server runs as
   MM_WALLET_FILE=/abs/path/mm-wallet.json   # bot key: bare WIF or JSON with "wif"; mode 600
   OWN_FULCRUM_IP=192.168.1.20         # optional: a chipnet Fulcrum of your own, port 50001; the public ones stand in for it
   ```

2. Send the bot's address (`optn-mm address`) some chipnet coins, in one payment or in many: it splits and merges them itself. With the settings of `compose.yml` it needs about 1.5 tBCH for its quotes and its offers on the chain, 1 tBCH for the options (`MM_OPTION_MAX_SATS`), 0.3 tBCH a day for those of others that have ended (`MM_SETTLE_DAILY_SATS`), and 0.5 tBCH for each visitor who asks for test coins (`MM_TEST_COINS_SATS`, up to 20 tBCH a day). `update.sh` sets more: five lots in each of the sixteen series, in the auction and on the chain, which takes about 20 tBCH. It fetches test dollars itself. An empty `MM_OPTION_DAYS=`, `MM_ONCHAIN_SERIES=` or `MM_DIRECT_HOURS=` in `.env` switches that part off, and the bot takes back what it has on offer there.
3. `docker compose -f deploy/chipnet-demo/compose.yml up -d --build`
4. Publish it over HTTPS, for example with Tailscale Funnel (anyone can open the link; no Tailscale account needed to visit):

   ```bash
   tailscale funnel --bg --https=8443 http://127.0.0.1:18100
   tailscale funnel --https=8443 off     # take it down
   ```

Testers need a chipnet wallet that supports WizardConnect (Paytaca or Selene in chipnet mode). The page gives them coins.

## The page on another host

The page does not have to come from this computer. [pages.yml](../../.github/workflows/pages.yml) puts it on GitHub Pages, where it uses the server at the address from step 4. That address is in the repository secret `DEMO_SERVER_URL`, for example `https://host.example:8443` without a slash at the end, so it stands in no file here and in no public log. Start the workflow after each update of the demo, so that the page fits the server:

```bash
gh secret set DEMO_SERVER_URL     # once; asks for the address
gh workflow run pages.yml
```

`VITE_SERVER_URL=https://host.example:8443 npm run build` writes such a page to `apps/web/dist` for any other web server. While the demo is away, the page says so and keeps trying.

### Mainnet

The menu at the top of the page switches between chipnet and mainnet. Each network has a server of its own, so orders, prices and coins never mix. Until there is one for mainnet, the page says that mainnet is not open yet. Once it runs, the page finds it by itself, and nothing has to be published again.

Say once where it will be:

```bash
gh secret set MAINNET_SERVER_URL     # for example https://host.example:10000
gh workflow run pages.yml
```

Then opening mainnet is starting its server, in a checkout of its own with the [settings for real money](../../README.md#server-deployment-docker-compose) in `.env`, and `WEB_BIND=127.0.0.1` and `WEB_PORT=8081` for a tunnel:

```bash
docker compose run --rm --build server optn-server preflight     # says what is wrong or missing
docker compose up -d --build
tailscale funnel --bg --https=10000 http://127.0.0.1:8081
```

`tailscale funnel --https=10000 off` closes it again. Nobody from outside has audited the contracts yet, and options work on chipnet only.

## Update it, and go back

```bash
deploy/chipnet-demo/update.sh              # the newest main
deploy/chipnet-demo/update.sh 1a2b3c4      # the version of that commit, for going back
```

Both build the version if this computer does not have it yet, copy the database to `~/optn-hedge-backups`, and start the version with the settings of its own commit. The site is away for a few seconds. Contracts and offers stay, because the database stays.

A newer server changes the database when its format has changed, and an older one then refuses it. The script says so, and the site is away until you choose one of these:

- `update.sh` puts the newer version back.
- `update.sh 1a2b3c4 ~/optn-hedge-backups/<date>-before-<commit>` starts the older one with the copy from before the change. The site then no longer knows what was opened after that copy, and does not pay it out. The script copies the newer database first, so `update.sh main <that copy>` brings it all back.

The script can keep a second site up to date as well, for example one for the local network. How that is set up is written at its top. That site does not read the `.env` from above, so name a Fulcrum of your own to both of them with `OWN_FULCRUM_IP=192.168.1.20 deploy/chipnet-demo/update.sh`.

## Test it

[scripts/chipnet](../../scripts/chipnet/README.md) has scripts that trade both contracts on a running site with test wallets, and one that checks a payout on the chain.
