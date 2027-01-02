#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.
#
# Puts a version of this repository on the chipnet demo and, with SECOND_SITE, on a site for the local network as well:
# another checkout of the website, which runs its docker-compose.yml with a bot and a relay of its own.
#
# It stands in the folder `open` of a checkout of the website, and the versions are those of the website.
#
#   deploy/chipnet-demo/update.sh                         the newest `main`
#   deploy/chipnet-demo/update.sh 1a2b3c4                 the version of that commit, for going back
#   deploy/chipnet-demo/update.sh 1a2b3c4 path/to/copy    the same, with the databases as they were in that copy
#
# It copies each database before it changes anything, and prints where to.
#
# Settings: SECOND_SITE (path of that checkout), WEB_PORT (8088) and BOT_WALLET_FILE (key of its bot),
# OWN_FULCRUM_IP and OWN_NODE_IP (a chipnet server and a chipnet node of your own, which both sites ask first on ports
# 50001 and 48333), DELPHI_FEED_WIF_FILE with DELPHI_TEST_FEED_CATEGORY and DELPHI_TEST_FEED_PUBKEY for the experimental
# chipnet feed, and those in ../update-lib.sh.
set -euo pipefail
# shellcheck source=deploy/update-lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/../update-lib.sh"
# Found now, because the script changes its folder before it reads the file.
demo_env=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/.env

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
  # Compose reads deploy/chipnet-demo/.env. The decision uses the same three settings,
  # from the shell first and from that file when the shell leaves them empty.
  DELPHI_FEED_WIF_FILE=$(demo_setting DELPHI_FEED_WIF_FILE)
  DELPHI_TEST_FEED_CATEGORY=$(demo_setting DELPHI_TEST_FEED_CATEGORY)
  DELPHI_TEST_FEED_PUBKEY=$(demo_setting DELPHI_TEST_FEED_PUBKEY)
  # The feed key stays on the demo. Both chipnet sites may read the same token.
  # An older commit has no delphi profile, so going back must not name it.
  demo_compose=(docker compose -f deploy/chipnet-demo/compose.yml)
  delphi=0
  if grep -q 'profiles: \["delphi"\]' deploy/chipnet-demo/compose.yml \
     && [ -n "$DELPHI_FEED_WIF_FILE" ] && [ -f "$DELPHI_FEED_WIF_FILE" ] \
     && [ -n "$DELPHI_TEST_FEED_CATEGORY" ] && [ -n "$DELPHI_TEST_FEED_PUBKEY" ]; then
    demo_compose+=(--profile delphi)
    delphi=1
    export DELPHI_FEED_WIF_FILE DELPHI_TEST_FEED_CATEGORY DELPHI_TEST_FEED_PUBKEY
  else
    # Empty shell values override .env, so the tab cannot come on without the updater.
    export DELPHI_TEST_FEED_CATEGORY= DELPHI_TEST_FEED_PUBKEY= DELPHI_FEED_WIF_FILE=
    # Compose leaves a disabled-profile container running after up --remove-orphans.
    stop_delphi_feed
  fi
  watched_by optn-chipnet-demo-mm-1
  install optn-chipnet-demo-server-1 "${DEMO_PORT:-18100}" "${demo_compose[@]}"
  if [ "$delphi" = 1 ]; then
    feed_ready "http://127.0.0.1:${DEMO_PORT:-18100}" updater
  fi

  test -n "${SECOND_SITE:-}" || return 0
  cd "$SECOND_SITE"
  need_clean_checkout
  git fetch -q origin main
  switch_to "$commit"
  export PAGE_DIR=$PWD API_PORT=${API_PORT:-18088}
  export WEB_PORT=${WEB_PORT:-8088} BCH_NETWORK=chipnet ELECTRUM_SERVERS=
  export OWN_ELECTRUM_SERVERS=${OWN_FULCRUM_IP:+$OWN_FULCRUM_IP:50001}
  export OWN_NODES=${OWN_NODE_IP:+$OWN_NODE_IP:48333} PUBLIC_NODES=
  export BOT_WALLET_FILE=${BOT_WALLET_FILE:-$HOME/.optn-hedge-chipnet/keeper.json}
  if [ "$delphi" = 1 ]; then
    export DELPHI_TEST_FEED_CATEGORY DELPHI_TEST_FEED_PUBKEY
  else
    export DELPHI_TEST_FEED_CATEGORY= DELPHI_TEST_FEED_PUBKEY=
  fi
  # The relay is open on this computer only. The public one has the older prices.
  export PRIMARY_ORACLE_RELAY_URL=http://oracle:7080 ORACLE_EXTERNAL_PORT=127.0.0.1:7080 ORACLE_KEEP_PRICES=1500
  watched_by optn-hedge-bot-1
  install optn-hedge-server-1 "$WEB_PORT" docker compose --profile bot --profile oracle
  if [ "$delphi" = 1 ]; then
    feed_ready "http://127.0.0.1:$WEB_PORT"
  fi
}

# The hedges that are made on a site name the key that may start their early auction. That is the one of its bot.
watched_by() {
  HEDGE_WATCH_PUBKEY=$(docker exec "$1" optn-mm address | sed -n 's/^pubkey *//p') || true
  test -n "$HEDGE_WATCH_PUBKEY" || fail "$1 does not say its public key, and without it nobody would end hedges early. Start it first"
  export HEDGE_WATCH_PUBKEY
}

# Compose leaves a disabled-profile container running. Remove it when the profile exists.
stop_delphi_feed() {
  grep -q 'profiles: \["delphi"\]' deploy/chipnet-demo/compose.yml || return 0
  docker compose -f deploy/chipnet-demo/compose.yml --profile delphi rm -sf delphi-feed >/dev/null 2>&1 || true
}

# Shell first, then one key from the demo .env that compose interpolates. Prints nothing else.
# The two locals stay on separate lines: Bash expands ${!key} before a same-line assignment.
# An empty shell value still falls back to .env, which is what the README asks for.
demo_setting() {
  local key=$1
  local val file
  val=${!key-}
  if [ -n "$val" ]; then
    printf '%s' "$val"
    return 0
  fi
  file=${DEMO_ENV_FILE:-$demo_env}
  python3 - "$key" "$file" <<'PY'
import os, re, sys

key, path = sys.argv[1], sys.argv[2]
LITERAL = "\0"

def parse_value(raw):
    text = raw.lstrip()
    if not text:
        return "", False
    if text[0] == "'":
        end = text.find("'", 1)
        return (text[1:] if end < 0 else text[1:end]), False
    if text[0] == '"':
        out = []
        i = 1
        escapes = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\", "$": LITERAL}
        while i < len(text):
            char = text[i]
            if char == "\\" and i + 1 < len(text):
                nxt = text[i + 1]
                if nxt in escapes:
                    out.append(escapes[nxt])
                else:
                    out.append("\\")
                    out.append(nxt)
                i += 2
                continue
            if char == '"':
                break
            out.append(char)
            i += 1
        return "".join(out), True
    cut = text.find(" #")
    if cut >= 0:
        text = text[:cut]
    return text.rstrip(), True

def matching_brace(value, open_at):
    depth = 0
    i = open_at
    while i < len(value):
        if value[i] == "{":
            depth += 1
        elif value[i] == "}":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1

def expand(value, lookup):
    out = []
    i = 0
    while i < len(value):
        char = value[i]
        if char == LITERAL:
            out.append("$")
            i += 1
            continue
        if char != "$":
            out.append(char)
            i += 1
            continue
        if i + 1 < len(value) and value[i + 1] == "$":
            out.append("$")
            i += 2
            continue
        if i + 1 < len(value) and value[i + 1] == "{":
            end = matching_brace(value, i + 1)
            if end < 0:
                out.append(value[i:])
                break
            body = value[i + 2 : end]
            i = end + 1
            name_match = re.match(r"[A-Za-z_][A-Za-z0-9_]*", body)
            if not name_match:
                out.append("${" + body + "}")
                continue
            name = name_match.group(0)
            rest = body[len(name) :]
            op, extra = "", ""
            for token in (":-", ":?", ":+", "-", "?", "+"):
                if rest.startswith(token):
                    op, extra = token, rest[len(token) :]
                    break
            current = lookup(name)
            present = current is not None
            filled = present and current != ""
            if op in (":-", "-"):
                use_default = (not filled) if op == ":-" else (not present)
                out.append(expand(extra, lookup) if use_default else current)
            elif op in (":+", "+"):
                use_alt = filled if op == ":+" else present
                out.append(expand(extra, lookup) if use_alt else "")
            elif op in (":?", "?"):
                missing = (not filled) if op == ":?" else (not present)
                if missing:
                    sys.stderr.write(
                        f"required variable {name} is missing a value: {extra}\n"
                    )
                    raise SystemExit(1)
                out.append(current or "")
            else:
                out.append(current or "")
            continue
        match = re.match(r"[A-Za-z_][A-Za-z0-9_]*", value[i + 1 :])
        if not match:
            out.append("$")
            i += 1
            continue
        name = match.group(0)
        i += 1 + len(name)
        out.append(lookup(name) or "")
    return "".join(out)

resolved = {}

def lookup(name):
    # The requested key already lost to a non-empty shell value in bash.
    # An empty shell value still falls back to this file.
    # Compose interpolates a .env value with the shell first, then keys already read.
    if name != key and name in os.environ:
        return os.environ[name]
    if name in resolved:
        return resolved[name]
    return None

if os.path.isfile(path):
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            stripped = line.rstrip("\r\n").lstrip()
            if not stripped or stripped.startswith("#"):
                continue
            if stripped.startswith("export "):
                stripped = stripped[7:].lstrip()
            if "=" not in stripped:
                continue
            name, raw = stripped.split("=", 1)
            value, do_expand = parse_value(raw)
            resolved[name.strip()] = expand(value, lookup) if do_expand else value

sys.stdout.write(resolved.get(key, ""))
PY
}

# Same freshness rule as the server: a positive price, and a timestamp within two hours either way.
feed_is_fresh() {
  python3 -c '
import json, sys, time
try:
    feed = json.load(sys.stdin)
except Exception:
    raise SystemExit(1)
if not isinstance(feed, dict) or feed.get("error"):
    raise SystemExit(1)
price = feed.get("priceCents")
stamp = feed.get("priceTimestamp")
if type(price) is not int or price <= 0:
    raise SystemExit(1)
if type(stamp) is not int or stamp <= 0:
    raise SystemExit(1)
raise SystemExit(0 if abs(time.time() - stamp) <= 7200 else 1)
'
}

# The tab is on only with a readable token. On the demo the updater must also be running,
# and a price older than two hours is refused, the same limit the server uses.
feed_ready() {
  local url=$1 need_updater=${2:-} i body
  for i in $(seq 60); do
    if [ -n "$need_updater" ] \
       && ! docker compose -f deploy/chipnet-demo/compose.yml --profile delphi ps --status running --services 2>/dev/null | grep -qx delphi-feed; then
      sleep 1
      continue
    fi
    body=$(curl -sf --connect-timeout 2 --max-time 5 "$url/api/v1/delphi/feed" || true)
    if printf '%s' "$body" | feed_is_fresh; then
      return 0
    fi
    sleep 1
  done
  fail "the Delphi feed at $url does not answer with a fresh price"
}

# All of it is read before git can change this file. Tests source this file and call the helpers.
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main "$@"
  exit
fi
