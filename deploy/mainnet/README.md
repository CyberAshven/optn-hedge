# Mainnet

The site for real coins: the server, a relay for the oracle prices and the web page, each in a locked-down container like those of the [chipnet demo](../chipnet-demo/README.md), behind a gate that lets the server reach the addresses in [gate.conf](gate.conf) and nothing else. It answers on this computer only.

The page is not part of this repository. Every `docker compose` command below needs `export PAGE_DIR=/abs/path/website`, a checkout of it. Without one, take the service `web` out of [compose.yml](compose.yml) and let your own page use the API.

It needs no coins to run. There is no bot, so nobody trades here with coins of whoever runs it. Nobody from outside has audited the site or its newer contracts yet, so it starts with limits:

| | Here | To change it |
| --- | --- | --- |
| Auction and order book, with the AnyHedge contract | On | |
| Largest contract, options included | 10 lots, which is 100 USD. Both sides together lock at most twice as much | `MAX_ORDER_LOTS` |
| On-chain offers | Off. While somebody has an open one, the page to take it back stays in the menu | `ONCHAIN_OFFERS=on` |
| Options, and hedges that the market settles | Off. Turning them off again leaves those that are open alone | `OPTION_DOLLAR=PUSD,MUSD`, or one of them |
| Who ends such hedges early, besides the hedger | Nobody | `HEDGE_WATCH_PUBKEY`, the public key of a bot ([docs/market-hedge.md](../../docs/market-hedge.md#who-watches)) |
| Spot orders: BCH against a dollar token at once | Off. Turning them off again leaves those that are open alone | `SPOT_DOLLAR=PUSD,MUSD`, or one of them |
| Fee | None | `OPTN_HEDGE_FEE_RECIPIENT_1`, up to `_3` |

## Start it

1. Create two folders that belong to uid 1000, which the server runs as. The one for backups belongs on another disk.
2. Create `deploy/mainnet/.env` (never commit it):

   ```bash
   MAINNET_DATA_DIR=/abs/path/mainnet-data
   MAINNET_BACKUP_DIR=/other/disk/mainnet-backups
   CHIPNET_SERVER_URL=https://host.example:8443   # where the menu at the top of the page finds chipnet
   OWN_FULCRUM_IP=192.168.1.20                    # optional: a mainnet Fulcrum of your own, port 50001; the public ones stand in for it
   OWN_NODE_IP=192.168.1.20                       # optional: a mainnet node of your own, port 8333; it gets payouts that no Fulcrum takes
   ```

3. Start it, and let it say what is wrong or missing. Then open http://127.0.0.1:18200.

   ```bash
   docker compose -f deploy/mainnet/compose.yml up -d --build
   docker compose -f deploy/mainnet/compose.yml exec server optn-server preflight
   ```

`tailscale serve --bg --https=10000 http://127.0.0.1:18200` opens it to the devices in your own Tailscale network, and `tailscale serve --https=10000 off` closes it again. The same with `funnel` in place of `serve` opens it to everybody. Do that after an audit.

## Update it, go back, and restore a backup

[update.sh](update.sh) works like the [one of the demo](../chipnet-demo/README.md#update-it-and-go-back): it copies the database first, and it can go back to an older version. It stops before it changes anything when the new settings name another folder for the data.

The server also writes a copy of its database to `MAINNET_BACKUP_DIR` at every start and then every six hours, and keeps the newest 28. To go back to one of them, stop the server and remove every file that begins with `optn-hedge.db`, because what a crash left in the others would get into the copy:

```bash
. deploy/mainnet/.env   # has the two folders
docker stop optn-mainnet-server-1
rm "${MAINNET_DATA_DIR:?}"/optn-hedge.db*
cp "${MAINNET_BACKUP_DIR:?}"/optn-hedge-<date>.db "$MAINNET_DATA_DIR"/optn-hedge.db
docker start optn-mainnet-server-1
```

Contracts that were opened after that copy are missing then, and this site does not pay them out. Their two sides can, with the contract file from the Contracts page.
