#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.
#
# Checks that update.sh reads Delphi settings the way compose interpolates .env,
# and that a feed answer is accepted only when the server would use it.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# shellcheck source=deploy/chipnet-demo/update.sh
. "$root/deploy/chipnet-demo/update.sh"

fail_test() {
  echo "test-update-settings: $1" >&2
  exit 1
}

expect_eq() {
  local got=$1 want=$2 label=$3
  [ "$got" = "$want" ] || fail_test "$label: got '$got', want '$want'"
}

env_file=$work/demo.env
cat > "$env_file" <<'EOF'
DELPHI_FEED_WIF_FILE=/abs/path/delphi-feed.json  # optional: chipnet Delphi feed key
DELPHI_TEST_FEED_CATEGORY=abc123  # with the pubkey and the key file
DELPHI_TEST_FEED_PUBKEY="quoted-pubkey"
DELPHI_FEED_HOME=$HOME/from-env
DELPHI_FEED_FALLBACK=${UNSET_DELPHI_TEST_SETTING:-fallback}
QUOTED_HASH="1234#5"
SINGLE_HOME='$HOME/literal'
BASE=/abs/path
FROM_BASE=${BASE}/delphi-feed.json
DOLLAR=abc$$def
ESCAPED="abc\$HOME"
PLUS=${HOME:+plus-set}
C=inner
NEST=${UNSET_A:-${C}}
NEST2=${UNSET_A:-x${C}y}
UNQUOTED_ESC=abc\$HOME
UNKNOWN_ESC="a\qb"
FORWARD=${LATER}/x
LATER=later
NESTED_PATH=${UNSET_DIR:-${HOME}}/delphi-feed.json
SET_X=1
PLUS_DASH=${SET_X+x-y}
SPACE_COMMENT=foo # c
EOF
printf 'TAB_COMMENT=foo\t# c\n' >> "$env_file"

export DEMO_ENV_FILE=$env_file
unset DELPHI_FEED_WIF_FILE DELPHI_TEST_FEED_CATEGORY DELPHI_TEST_FEED_PUBKEY || true
unset DELPHI_FEED_HOME DELPHI_FEED_FALLBACK QUOTED_HASH SINGLE_HOME UNSET_DELPHI_TEST_SETTING || true
unset BASE FROM_BASE DOLLAR ESCAPED PLUS || true
unset C NEST NEST2 UNQUOTED_ESC UNKNOWN_ESC FORWARD LATER NESTED_PATH UNSET_A UNSET_DIR || true
unset SET_X PLUS_DASH SPACE_COMMENT TAB_COMMENT REQUIRED_MISS UNSET_Q || true

expect_eq "$(demo_setting DELPHI_TEST_FEED_CATEGORY)" "abc123" "unquoted inline comment"
expect_eq "$(demo_setting DELPHI_FEED_WIF_FILE)" "/abs/path/delphi-feed.json" "README-style key path"
expect_eq "$(demo_setting DELPHI_TEST_FEED_PUBKEY)" "quoted-pubkey" "double quotes"
expect_eq "$(demo_setting DELPHI_FEED_HOME)" "$HOME/from-env" "unquoted interpolation"
expect_eq "$(demo_setting DELPHI_FEED_FALLBACK)" "fallback" "default interpolation"
expect_eq "$(demo_setting QUOTED_HASH)" "1234#5" "quoted hash"
expect_eq "$(demo_setting SINGLE_HOME)" '$HOME/literal' "single quotes stay literal"
expect_eq "$(demo_setting FROM_BASE)" "/abs/path/delphi-feed.json" "same-file interpolation"
expect_eq "$(demo_setting DOLLAR)" 'abc$def' "double dollar"
expect_eq "$(demo_setting ESCAPED)" 'abc$HOME' "escaped dollar"
expect_eq "$(demo_setting PLUS)" "plus-set" "plus interpolation"
expect_eq "$(demo_setting NEST)" "inner" "nested default"
expect_eq "$(demo_setting NEST2)" "xinnery" "nested default with text"
expect_eq "$(demo_setting UNQUOTED_ESC)" "abc\\$HOME" "unquoted escaped dollar keeps the slash"
expect_eq "$(demo_setting UNKNOWN_ESC)" 'a\qb' "unknown double-quote escape"
expect_eq "$(demo_setting FORWARD)" "/x" "forward same-file reference stays blank"
expect_eq "$(demo_setting NESTED_PATH)" "$HOME/delphi-feed.json" "nested path default"
expect_eq "$(demo_setting PLUS_DASH)" "x-y" "plus operator before a dash"
expect_eq "$(demo_setting SPACE_COMMENT)" "foo" "space inline comment"
expect_eq "$(demo_setting TAB_COMMENT)" $'foo\t# c' "tab before hash stays in the value"
expect_eq "$(demo_setting MISSING_DELPHI_KEY)" "" "missing key"
required_file=$work/required.env
printf 'REQUIRED_MISS=${UNSET_Q?no-such}\n' > "$required_file"
if DEMO_ENV_FILE=$required_file demo_setting REQUIRED_MISS >/dev/null 2>&1; then
  fail_test "required missing variable was accepted"
fi

DELPHI_TEST_FEED_CATEGORY=from-shell
export DELPHI_TEST_FEED_CATEGORY
expect_eq "$(demo_setting DELPHI_TEST_FEED_CATEGORY)" "from-shell" "shell wins over .env"

DELPHI_TEST_FEED_CATEGORY=
export DELPHI_TEST_FEED_CATEGORY
expect_eq "$(demo_setting DELPHI_TEST_FEED_CATEGORY)" "abc123" "empty shell falls back to .env"

# Keep a wide margin past the two-hour window. A stamp only one second outside
# becomes valid if this script itself takes more than a second to reach the check.
now=$(date +%s)
fresh=$(printf '{"priceCents":18473,"priceTimestamp":%s,"error":null}' "$now")
printf '%s' "$fresh" | feed_is_fresh || fail_test "fresh positive price was refused"
printf '%s' '{"priceCents":0,"priceTimestamp":'"$now"',"error":null}' | feed_is_fresh && fail_test "zero price was accepted"
printf '%s' '{"priceCents":18473,"priceTimestamp":'"$((now + 10000))"',"error":null}' | feed_is_fresh && fail_test "future timestamp was accepted"
printf '%s' '{"priceCents":18473,"priceTimestamp":'"$((now - 10000))"',"error":null}' | feed_is_fresh && fail_test "stale timestamp was accepted"
printf '%s' '{"priceCents":18473,"error":null}' | feed_is_fresh && fail_test "missing timestamp was accepted"
printf '%s' '{"priceCents":"18473","priceTimestamp":'"$now"',"error":null}' | feed_is_fresh && fail_test "string price was accepted"
printf '%s' '{"error":"no token"}' | feed_is_fresh && fail_test "error body was accepted"

echo "test-update-settings: ok"
