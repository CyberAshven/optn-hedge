#!/usr/bin/env bash
# Puts the newest `main` on the chipnet demo and, with SECOND_SITE, on a site for the local network as well: another
# checkout of this repository, which runs docker-compose.yml with a bot and a relay of its own.
# First it keeps what is needed to go back: the images of now under the tag you name, and a copy of each database.
#
#   deploy/chipnet-demo/update.sh before-my-change
#
# Settings: SECOND_SITE (path of that checkout), WEB_PORT (8088) and BOT_WALLET_FILE (key of its bot),
# KEEP_DIR (~/optn-hedge-backups, for the copies), BUILD_JOBS (6).
set -euo pipefail

images=(optn-chipnet-demo-{server,oracle,web,mm})
second_images=(optn-hedge-{server,oracle,web,bot})

keep_images() {
  for image in "$@"; do
    # A tag from a run that failed half way is the older one, so it stays.
    docker image inspect "$image:$tag" >/dev/null 2>&1 || docker tag "$image" "$image:$tag"
  done
}

# Stops the server first, so that nothing is missing in the copy.
keep_database() {
  local container=$1 copy="$keep/$1-$(date +%Y%m%d-%H%M%S)"
  mkdir -p "$copy"
  docker stop "$container" >/dev/null
  docker run --rm --network none --user "$(id -u):$(id -g)" --volumes-from "$container:ro" -v "$copy:/copy" \
    "${images[0]}" sh -c 'cp /data/optn-hedge.db* /copy/'
  ls -l "$copy"
}

fail() {
  echo "$PWD: $1" >&2
  exit 1
}

need_clean_checkout() {
  test -z "$(git status --short --untracked-files=no)" || fail 'this checkout has changes of its own'
}

# Waits until the site answers.
health() {
  curl -sf --retry 60 --retry-delay 1 --retry-all-errors "http://127.0.0.1:$1/api/v1/health" && echo
}

main() {
  tag=${1:?Name a tag for the images that run now}
  # Not BACKUP_DIR: the server has a setting of that name, and docker compose would hand this one on to it.
  keep=${KEEP_DIR:-$HOME/optn-hedge-backups}/$tag
  # What both bots offer: every end date of the Market page, in both contracts.
  export MM_SERIES=USD-HEDGE-1D,USD-HEDGE-7D,USD-HEDGE-30D,USD-HEDGE-90D,USD-LONG_2X-1D,USD-SHORT_2X-1D
  export MM_LOTS=10 MM_OPTION_DAYS=1,7,30

  cd "$(dirname "${BASH_SOURCE[0]}")/../.."
  need_clean_checkout
  test "$(git branch --show-current)" = main || fail 'this checkout is not on main'
  git pull -q --ff-only origin main
  git log --oneline -1
  local commit compose=(docker compose -f deploy/chipnet-demo/compose.yml)
  commit=$(git rev-parse HEAD)
  keep_images "${images[@]}"
  "${compose[@]}" build -q --build-arg CARGO_BUILD_JOBS="${BUILD_JOBS:-6}"
  keep_database optn-chipnet-demo-server-1
  "${compose[@]}" up -d
  health "${DEMO_PORT:-18100}"

  test -n "${SECOND_SITE:-}" || return 0
  cd "$SECOND_SITE"
  need_clean_checkout
  git fetch -q origin main
  git checkout -q --detach "$commit"
  keep_images "${second_images[@]}"
  # The Dockerfiles are the same, so the images are too.
  for index in "${!images[@]}"; do docker tag "${images[index]}" "${second_images[index]}"; done
  export WEB_PORT=${WEB_PORT:-8088} BCH_NETWORK=chipnet ELECTRUM_SERVERS=
  export BOT_WALLET_FILE=${BOT_WALLET_FILE:-$HOME/.optn-hedge-chipnet/keeper.json}
  # The relay is open on this computer only. The public one has the older prices.
  export PRIMARY_ORACLE_RELAY_URL=http://oracle:7080 ORACLE_EXTERNAL_PORT=127.0.0.1:7080 ORACLE_KEEP_PRICES=1500
  keep_database optn-hedge-server-1
  docker compose --profile bot --profile oracle up -d --no-build --remove-orphans
  health "$WEB_PORT"
}

# All of it is read before `git pull` can change this file.
main "$@"
exit
