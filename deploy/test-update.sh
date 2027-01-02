#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.
#
# Runs the update scripts in a small website of its own, with this repository's `deploy` in its folder `open`, and with
# stand-ins for docker and curl that write down what they are asked for. Nothing here touches a real site.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME=$work/home GIT_CONFIG_COUNT=4 \
  GIT_CONFIG_KEY_0=protocol.file.allow GIT_CONFIG_VALUE_0=always GIT_CONFIG_KEY_1=user.name GIT_CONFIG_VALUE_1=test \
  GIT_CONFIG_KEY_2=user.email GIT_CONFIG_VALUE_2=test@example.invalid GIT_CONFIG_KEY_3=init.defaultBranch GIT_CONFIG_VALUE_3=main
unset DELPHI_FEED_WIF_FILE DELPHI_TEST_FEED_CATEGORY DELPHI_TEST_FEED_PUBKEY DEMO_ENV_FILE SECOND_SITE PAGE_DIR KEEP_DIR || true

# --- Stand-ins ---------------------------------------------------------------
mkdir -p "$work/bin" "$HOME" "$work/data" "$work/other"
cat >"$work/bin/docker" <<'EOF'
#!/usr/bin/env bash
echo "docker $* watch=${HEDGE_WATCH_PUBKEY:-}" >>"$CALLS"
case "$*" in
  *'.Mounts'*) test -n "$RUNNING_DATA" && echo "$RUNNING_DATA" ;;
  inspect*) echo user ;;
  exec*) test -n "$BOT_KEY" && printf 'address bchtest:q\npubkey  %s\n' "$BOT_KEY" ;;
  *'config --images') echo site-server ;;
  *'config --format json') test -n "$NEW_DATA" && echo "{\"services\":{\"server\":{\"volumes\":[{\"type\":\"bind\",\"source\":\"$NEW_DATA\",\"target\":\"/data\"}]}}}" ;;
  *'ps --status running'*) echo delphi-feed ;;
  run*) touch "$KEPT" ;;
esac
EOF
cat >"$work/bin/curl" <<'EOF'
#!/usr/bin/env bash
echo "{\"priceCents\":18000,\"priceTimestamp\":$(date +%s)}"
EOF
chmod +x "$work/bin/"*
export PATH=$work/bin:$PATH CALLS=$work/calls KEPT=$work/kept RUNNING_DATA=$work/data NEW_DATA=$work/data BOT_KEY=02ab

# --- A website with the open part in it --------------------------------------
commit_all() { git -C "$1" add -A && git -C "$1" commit -qm "$2"; }
git init -q "$work/open-origin"
cp -r "$root/deploy" "$work/open-origin/deploy"
rm -f "$work"/open-origin/deploy/*/.env
echo .env >"$work/open-origin/.gitignore"
commit_all "$work/open-origin" one
git init -q "$work/site-origin"
git -C "$work/site-origin" submodule --quiet add "$work/open-origin" open
commit_all "$work/site-origin" one
git clone -q --recurse-submodules "$work/site-origin" "$work/site" 2>/dev/null
touch "$work/feed.json"
printf 'DELPHI_FEED_WIF_FILE=%s\nDELPHI_TEST_FEED_CATEGORY=ab\nDELPHI_TEST_FEED_PUBKEY=02\n' "$work/feed.json" \
  >"$work/site/open/deploy/chipnet-demo/.env"

# Another version, whose `open` is another one too.
new_version() {
  echo "$1" >"$work/open-origin/version"
  commit_all "$work/open-origin" "$1"
  git -C "$work/site-origin/open" pull -q origin main
  commit_all "$work/site-origin" "$1"
}

fail_test() {
  echo "test-update: $1" >&2
  cat "$work/out" >&2
  exit 1
}
# Runs an update from the top of the website, the way its README says.
update() {
  local site=$1
  shift
  : >"$CALLS"
  rm -f "$KEPT"
  (cd "$work/site" && "open/deploy/$site/update.sh" "$@") >"$work/out" 2>&1
}
called() { grep -q -- "$1" "$CALLS"; }
at_main() { test -z "$(git -C "$work/site" status --short --untracked-files=no)"; }

update chipnet-demo || fail_test 'the newest version does not go on'
called '--profile delphi up -d' || fail_test 'the feed is off although .env has its settings'
called '--profile delphi rm' && fail_test 'the feed was removed'
called 'up -d.* watch=02ab$' || fail_test 'the server does not get the key of the bot that watches'
update mainnet || fail_test 'mainnet: the newest version does not go on'
called 'mainnet/compose.yml up -d' || fail_test 'mainnet was not started'

new_version two
update chipnet-demo nonsense && fail_test 'a version that does not exist went on'
called docker && fail_test 'docker was called for a version that does not exist'
at_main || fail_test 'the checkout is locked after a mistyped version'
test "$(cat "$work/site/open/version")" = two || fail_test 'the open part did not follow the website'

new_version three
git -C "$work/site" pull -q
update chipnet-demo && fail_test 'it went on from a folder that is at another version'
grep -q 'git submodule update' "$work/out" || fail_test 'it does not say how to put the folder right'
git -C "$work/site" submodule --quiet update
update chipnet-demo HEAD~1 || fail_test 'an older version does not go on'
at_main || fail_test 'the checkout is not at main again'

# Stops before the server does, and says why.
refuses() {
  grep -q -- "$1" "$work/out" || fail_test "it does not say: $1"
  called 'docker stop' && fail_test 'it stopped the server before it looked'
  return 0
}
NEW_DATA=$work/other update mainnet && fail_test 'the site moved to other data'
refuses 'another place for its data'
NEW_DATA='' update mainnet && fail_test 'it went on without the settings'
refuses 'are not complete'
BOT_KEY='' update chipnet-demo && fail_test 'it went on without the key of the bot'
refuses 'does not say its public key'
RUNNING_DATA='' update mainnet && fail_test 'it went on without a site'
refuses 'Start the site once by hand'

git -C "$work/site" checkout -q --detach
update mainnet && fail_test 'it went on from a checkout that is not on main'
refuses 'git checkout main'
echo 'test-update: ok'
