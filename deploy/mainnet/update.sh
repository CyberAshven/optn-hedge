#!/usr/bin/env bash
# Puts a version of this repository on the mainnet site, which has to run already.
#
#   deploy/mainnet/update.sh                         the newest `main`
#   deploy/mainnet/update.sh 1a2b3c4                 the version of that commit, for going back
#   deploy/mainnet/update.sh 1a2b3c4 path/to/copy    the same, with the database as it was in that copy
#
# It copies the database before it changes anything, and prints where to. Settings: those in ../update-lib.sh.
set -euo pipefail
# shellcheck source=deploy/update-lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/../update-lib.sh"

main() {
  choose_version "$@"
  install optn-mainnet-server-1 "${MAINNET_PORT:-18200}" docker compose -f deploy/mainnet/compose.yml
}

# All of it is read before git can change this file.
main "$@"
exit
