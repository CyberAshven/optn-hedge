#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.
#
# Puts DEMO_SERVER_URL and MAINNET_SERVER_URL into the page for testers in the folder $1, and prints neither.
set -euo pipefail
: "${DEMO_SERVER_URL:?is not set}"
export DEMO_SERVER_URL MAINNET_SERVER_URL="${MAINNET_SERVER_URL:-}"
python3 - "$1" <<'PY'
import os, pathlib, sys

named = {
    "https://demo-server.invalid": os.environ["DEMO_SERVER_URL"],
    "https://mainnet-server.invalid": os.environ["MAINNET_SERVER_URL"],
}
found = set()
for file in pathlib.Path(sys.argv[1]).rglob("*.js"):
    text = file.read_text()
    for name, address in named.items():
        if name in text:
            found.add(name)
            text = text.replace(name, address)
    file.write_text(text)
missing = named.keys() - found
if missing:
    sys.exit(f"the page does not name {', '.join(sorted(missing))}")
PY
