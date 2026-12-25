#!/usr/bin/env bash
# Puts a version of this repository on the chipnet demo and, with SECOND_SITE, on a site for the local network as well:
# another checkout, which runs docker-compose.yml with a bot and a relay of its own.
#
#   deploy/chipnet-demo/update.sh                         the newest `main`
#   deploy/chipnet-demo/update.sh 1a2b3c4                 the version of that commit, for going back
#   deploy/chipnet-demo/update.sh 1a2b3c4 path/to/copy    the same, with the databases as they were in that copy
#
# It copies each database before it changes anything, and prints where to. The images of a version stay under the name
# of its commit, so that going back to it needs no new build.
#
# Settings: SECOND_SITE (path of that checkout), WEB_PORT (8088) and BOT_WALLET_FILE (key of its bot),
# KEEP_DIR (~/optn-hedge-backups, for the copies), BUILD_JOBS (6), OWN_FULCRUM_IP (a chipnet server of your own, which
# both sites ask first on port 50001).
set -euo pipefail

fail() {
  echo "$PWD: $1" >&2
  exit 1
}

need_clean_checkout() {
  test -z "$(git status --short --untracked-files=no)" || fail 'this checkout has changes of its own'
}

# Takes the images of this version, or builds them. $@ is the docker compose command of the site.
get_images() {
  local image images missing=
  images=$("$@" config --images)
  for image in $images; do docker tag "$image:$commit" "$image" 2>/dev/null || missing=yes; done
  test -n "$missing" || return 0
  "$@" build -q --build-arg CARGO_BUILD_JOBS="${BUILD_JOBS:-6}"
  for image in $images; do docker tag "$image" "$image:$commit"; done
}

# Runs a command as a user next to the data of a server, with a folder of this computer in addition.
beside() {
  local server=$1 user=$2 folder=$3 command=$4
  docker run --rm --network none --user "$user" --volumes-from "$server" -v "$folder" \
    "$(docker inspect -f '{{.Image}}' "$server")" sh -c "$command"
}

# Stops the server first, so that nothing is missing in the copy.
keep_database() {
  local server=$1 copy="$keep/$1"
  mkdir -p "$copy"
  docker stop "$server" >/dev/null
  beside "$server" "$(id -u):$(id -g)" "$copy:/copy" 'cp /data/optn-hedge.db* /copy/'
  ls -l "$copy"
}

put_database_back() {
  local server=$1
  beside "$server" "$(docker inspect -f '{{.Config.User}}' "$server")" "$old/$server:/copy:ro" \
    'rm -f /data/optn-hedge.db* && cp /copy/optn-hedge.db* /data/'
}

# Puts the version in the current directory on a site.
install() {
  local server=$1 port=$2
  shift 2
  test -z "$old" || test -f "$old/$server/optn-hedge.db" || fail "$old has no copy of the database of $server"
  get_images "$@"
  keep_database "$server"
  test -z "$old" || put_database_back "$server"
  "$@" up -d --no-build --remove-orphans
  curl -sf --retry 60 --retry-delay 1 --retry-all-errors "http://127.0.0.1:$port/api/v1/health" && echo && return
  docker logs --tail 5 "$server" >&2
  fail "the site does not answer. Its database is in $keep/$server as it was before"
}

main() {
  old=${2:+$(realpath "$2")}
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

  cd "$(dirname "${BASH_SOURCE[0]}")/../.."
  need_clean_checkout
  test "$(git branch --show-current)" = main || fail 'this checkout is not on main'
  git pull -q --ff-only origin main
  commit=$(git rev-parse --verify -q "${1:-main}^{commit}") || fail "there is no commit $1"
  git log --oneline -1 "$commit"
  # Not BACKUP_DIR: the server has a setting of that name, and docker compose would hand this one on to it.
  keep=${KEEP_DIR:-$HOME/optn-hedge-backups}/$(date +%Y%m%d-%H%M%S)-before-${commit:0:7}

  # Every version comes with the settings of its containers, so they are taken from the same commit.
  # shellcheck disable=SC2064
  trap "git -C '$PWD' checkout -q main" EXIT
  git checkout -q --detach "$commit"
  install optn-chipnet-demo-server-1 "${DEMO_PORT:-18100}" docker compose -f deploy/chipnet-demo/compose.yml

  test -n "${SECOND_SITE:-}" || return 0
  cd "$SECOND_SITE"
  need_clean_checkout
  git fetch -q origin main
  git checkout -q --detach "$commit"
  export WEB_PORT=${WEB_PORT:-8088} BCH_NETWORK=chipnet ELECTRUM_SERVERS=
  export OWN_ELECTRUM_SERVERS=${OWN_FULCRUM_IP:+$OWN_FULCRUM_IP:50001}
  export BOT_WALLET_FILE=${BOT_WALLET_FILE:-$HOME/.optn-hedge-chipnet/keeper.json}
  # The relay is open on this computer only. The public one has the older prices.
  export PRIMARY_ORACLE_RELAY_URL=http://oracle:7080 ORACLE_EXTERNAL_PORT=127.0.0.1:7080 ORACLE_KEEP_PRICES=1500
  install optn-hedge-server-1 "$WEB_PORT" docker compose --profile bot --profile oracle
}

# All of it is read before git can change this file.
main "$@"
exit
