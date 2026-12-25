# Chipnet demo

A public test deployment on BCH chipnet (test coins, no real value): the server, a relay for the oracle prices, the web app and the reference market maker (`crates/optn-mm`), each in a locked-down container (read-only filesystem, no Linux capabilities, non-root where the image allows, memory, CPU and process limits). Only the web container is published, on `127.0.0.1`.

1. Create `deploy/chipnet-demo/.env` (never commit it):

   ```bash
   DEMO_FEE_ADDRESS=bchtest:...        # chipnet address that receives the settlement fee
   DEMO_DATA_DIR=/abs/path/demo-data   # owned by uid 1000, which the server runs as
   MM_WALLET_FILE=/abs/path/mm-wallet.json   # bot key: bare WIF or JSON with "wif"; mode 600
   ```

2. Fund the bot's address (`optn-mm address`) with about 16 chipnet coins of 0.15 tBCH each. It needs one for each of its twelve quotes and a few more to replace those that are filled. Add a larger one of about 1.5 tBCH for the options: those on offer and those sold lock up to 1 tBCH (`MM_OPTION_MAX_SATS`), and the bot pays up to 0.3 tBCH a day for those of others that have ended (`MM_SETTLE_DAILY_SATS`). It fetches test dollars itself. With `MM_OPTION_DAYS=` in `.env` it writes no options, and takes back those on offer.
3. `docker compose -f deploy/chipnet-demo/compose.yml up -d --build`
4. Publish it over HTTPS, for example with Tailscale Funnel (anyone can open the link; no Tailscale account needed to visit):

   ```bash
   tailscale funnel --bg --https=8443 http://127.0.0.1:18100
   tailscale funnel --https=8443 off     # take it down
   ```

Testers need a chipnet wallet that supports WizardConnect (Paytaca or Selene in chipnet mode) and some chipnet coins.

## The page on another host

The page does not have to come from this computer. [pages.yml](../../.github/workflows/pages.yml) puts it on GitHub Pages, where it uses the server at the address from step 4. That address is in the repository secret `DEMO_SERVER_URL`, for example `https://host.example:8443` without a slash at the end, so it stands in no file here and in no public log. Start the workflow after each update of the demo, so that the page fits the server:

```bash
gh secret set DEMO_SERVER_URL     # once; asks for the address
gh workflow run pages.yml
```

`VITE_SERVER_URL=https://host.example:8443 npm run build` writes such a page to `apps/web/dist` for any other web server. While the demo is away, the page says so and keeps trying.

## Update it

`deploy/chipnet-demo/update.sh before-my-change` pulls `main`, builds it and starts it. The images that ran before stay under the tag you name, and `~/optn-hedge-backups/before-my-change/` gets a copy of the database. The site is away for a few seconds. To go back, give the old images the tag `latest` again (`docker tag optn-chipnet-demo-server:before-my-change optn-chipnet-demo-server`, the same for `oracle`, `web` and `mm`), put the copy of the database into `DEMO_DATA_DIR`, and run `docker compose -f deploy/chipnet-demo/compose.yml up -d`.

The script can keep a second site up to date as well, for example one for the local network. How that is set up is written at its top.

## Test it

[scripts/chipnet](../../scripts/chipnet/README.md) has scripts that trade both contracts on a running site with test wallets, and one that checks a payout on the chain.
