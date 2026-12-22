# optn-mm

Reference market maker for OPTN Hedge. It keeps one short and one long order open in each configured series, priced `mid ± half_spread` basis points, each backed by one of its own coins. When an order is matched it commits that coin to the contract's funding and signs its inputs, so its fills fund without a person. It also takes on-chain offers whose premium is at least as good as its own quote. It is an ordinary trader with its own key: it never holds anyone else's funds.

```bash
cargo build --release --locked -p optn-mm
export MM_WIF_FILE=/path/to/mm-wallet.json   # bare WIF, or JSON with a "wif" field
export OPTN_API_URL=http://127.0.0.1:8080    # http:// only: run it next to the server
optn-mm address    # funding address and public key
optn-mm once       # one funding pass and one quote pass
optn-mm run        # loop
```

| Variable | Default | Meaning |
| --- | --- | --- |
| `MM_NETWORK` | `chipnet` | `mainnet` or `chipnet` |
| `MM_SERIES` | `USD-HEDGE-1D,USD-LONG_2X-1D` | Series to quote |
| `MM_LOTS` | `1` | Lots per quote |
| `MM_MID_BPS` | `0` | Mid premium; positive means the short pays the long |
| `MM_HALF_SPREAD_BPS` | `25` | Distance of each quote from mid; the bot earns this on each fill |
| `MM_TAKE_LOTS` | `MM_LOTS` | Most lots to take from one on-chain offer; `0` takes none |
| `MM_MAX_FEE_BPS` | `100` | Largest settlement fee the bot accepts in a prepared take |
| `MM_POLL_SECONDS` | `5` | Funding check interval (must be well under the server's signing window) |
| `MM_REQUOTE_SECONDS` | `30` | Quote refresh interval |

Coins: each open quote reserves one coin that covers the order (`/api/v1/series/:id/required-funds`), so fund the bot with several coins rather than one large one. A partly filled order is cancelled and re-quoted with a fresh coin. Add the bot's IP to `RATE_LIMIT_EXEMPT_IPS` on the server.

On-chain offers: the server prepares the transaction, and the bot computes the contract script, the amounts, its own cost and its change itself (`src/hedge.rs`). It signs only when they agree, the offer really has the terms of its series (oracle key, lot size, liquidation prices, duration), the start price was signed in the last 5 minutes, and the cost is within `MM_MAX_FEE_BPS`. The covenant itself refuses a price the oracle did not sign.

Signing is low-S DER ECDSA (RustCrypto `k256`, RFC 6979), which the server accepts for order and funding digests and the BCH VM accepts for P2PKH inputs. `tests/vectors/vectors.json` is generated from libauth by `tests/vectors/generate.mts`; the tests check keys, addresses, the `SIGHASH_ALL|FORKID` digest, the funding-inputs digest and whole signed transactions against it byte for byte.

Dependency note: `ecdsa` 0.17.1 was 3 days old when added (2026-12-12). It is the only non-yanked 0.17 release (0.17.0 was yanked for a P-521 issue that 0.17.1 fixes), it was published by the RustCrypto release workflow, and its `src/` matched the `ecdsa/v0.17.1` tag on GitHub file for file.
