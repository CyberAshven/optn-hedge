# Chipnet demo

A public test deployment on BCH chipnet (test coins, no real value): the server, a relay for the oracle prices, the web app and the reference market maker (`crates/optn-mm`), each in a locked-down container (read-only filesystem, no Linux capabilities, non-root where the image allows, memory and process limits). Only the web container is published, on `127.0.0.1`.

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
