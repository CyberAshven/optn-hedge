#!/usr/bin/env bash
# Puts a version of this repository on the chipnet demo and, with SECOND_SITE, on a site for the local network as well:
# another checkout, which runs docker-compose.yml with a bot and a relay of its own.
#
#   deploy/chipnet-demo/update.sh                         the newest `main`
#   deploy/chipnet-demo/update.sh 1a2b3c4                 the version of that commit, for going back
#   deploy/chipnet-demo/update.sh 1a2b3c4 path/to/copy    the same, with the databases as they were in that copy
#
# It copies each database before it changes anything, and prints where to.
#
# Settings: SECOND_SITE (path of that checkout), WEB_PORT (8088) and BOT_WALLET_FILE (key of its bot),
# OWN_FULCRUM_IP and OWN_NODE_IP (a chipnet server and a chipnet node of your own, which both sites ask first on ports
# 50001 and 48333), and those in ../update-lib.sh.
set -euo pipefail
# shellcheck source=deploy/update-lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/../update-lib.sh"

main() {
  # What both bots offer: every series, in the auction and on the chain, options, and contracts with free terms.
  MM_SERIES=$(printf 'USD-%s,' {HEDGE,LONG_2X,LONG_4X,SHORT_2X}-{1D,7D,30D,90D})
  export MM_SERIES MM_LOTS=5 MM_OPTION_DAYS=1,7,30
  export MM_ONCHAIN_SERIES=$MM_SERIES MM_ONCHAIN_LOTS=5
  export MM_DIRECT_HOURS=2,24,168 MM_DIRECT_BCH=0.05 MM_DIRECT_PREMIUM_BPS=0 MM_DIRECT_MAX_SATS=30000000
  export MM_EARLY_CLOSE_BPS=50
  # Several people may take the same quote at once, and each of them gets a contract with a coin of its own.
  export MM_SPARE_COINS=8
  # Half a coin for each newcomer, and twenty in a day.
  export MM_TEST_COINS_SATS=50000000 MM_TEST_COINS_DAILY_SATS=2000000000

  choose_version "$@"
  install optn-chipnet-demo-server-1 "${DEMO_PORT:-18100}" docker compose -f deploy/chipnet-demo/compose.yml

  test -n "${SECOND_SITE:-}" || return 0
  cd "$SECOND_SITE"
  need_clean_checkout
  git fetch -q origin main
  git checkout -q --detach "$commit"
  export WEB_PORT=${WEB_PORT:-8088} BCH_NETWORK=chipnet ELECTRUM_SERVERS=
  export OWN_ELECTRUM_SERVERS=${OWN_FULCRUM_IP:+$OWN_FULCRUM_IP:50001}
  export OWN_NODES=${OWN_NODE_IP:+$OWN_NODE_IP:48333} PUBLIC_NODES=
  export BOT_WALLET_FILE=${BOT_WALLET_FILE:-$HOME/.optn-hedge-chipnet/keeper.json}
  # The relay is open on this computer only. The public one has the older prices.
  export PRIMARY_ORACLE_RELAY_URL=http://oracle:7080 ORACLE_EXTERNAL_PORT=127.0.0.1:7080 ORACLE_KEEP_PRICES=1500
  install optn-hedge-server-1 "$WEB_PORT" docker compose --profile bot --profile oracle
}

# All of it is read before git can change this file.
main "$@"
exit
