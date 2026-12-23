# optn-mm

Reference market maker for OPTN Hedge. It keeps one short and one long order open in each configured series, priced `mid ± half_spread` basis points, each backed by one of its own coins. When an order is matched it commits that coin to the contract's funding and signs its inputs, so its fills fund without a person. It also takes on-chain offers whose premium is at least as good as its own quote, and pays out options that have ended, so that a holder has nothing to do. It is an ordinary trader with its own key: it never holds anyone else's funds.

```bash
cargo build --release --locked -p optn-mm
export MM_WIF_FILE=/path/to/mm-wallet.json   # bare WIF, or JSON with a "wif" field
export OPTN_API_URL=http://127.0.0.1:8080    # http:// only: run it next to the server
optn-mm address    # funding address and public key
optn-mm once       # one pass of everything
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
| `MM_SETTLE_MARGIN_BPS` | `50` | What settling an ended option has to earn, as a part of its strike; `none` settles none |
| `MM_SETTLE_DAILY_SATS` | `100000000` | Most BCH to pay for the strikes of ended options in 24 hours, in sats |
| `MM_POLL_SECONDS` | `5` | Funding check interval (must be well under the server's signing window) |
| `MM_REQUOTE_SECONDS` | `30` | Quote refresh interval |

Coins: each open quote reserves one coin that covers the order (`/api/v1/series/:id/required-funds`), so fund the bot with several coins rather than one large one. A partly filled order is cancelled and re-quoted with a fresh coin. Add the bot's IP to `RATE_LIMIT_EXEMPT_IPS` on the server.

On-chain offers: the server prepares the transaction, and the bot builds the same transaction itself (`optn-core`, `src/checks.rs`). It signs only when the two are identical, the offer really has the terms of its series (oracle key, lot size, liquidation prices, duration), the start price was signed in the last 5 minutes and is within 1% of the current one, and the cost is within `MM_MAX_FEE_BPS`. The covenant itself refuses a price the oracle did not sign.

Ended options: when an option is over, anybody may do the swap for its holder and keep what is above the holder's share. That share starts at everything and falls to nothing within twelve hours ([`contracts/option.cash`](../../contracts/option.cash)). The bot settles as soon as it can afford the share, and pays the holder the whole gain at the current price, less its margin (`MM_SETTLE_MARGIN_BPS` of the strike) and its costs (2,000 sats, or more if it has to pay with many small coins). An option that is worth nothing at the end is left alone. Those worth most come first, five in a round, and one that fails is tried again after ten minutes. Anybody can run a second bot like it, and the faster and cheaper of the two settles.

The contract knows no price, but this bot goes by one: the signed price of the dollar series. Without one from the last ten minutes it settles nothing.

It pays with BCH for puts and with dollar tokens for calls, from coins that no quote and no matched contract of it needs, the largest first. `MM_SETTLE_DAILY_SATS` limits the BCH. With real dollars a settlement is a trade at the market price, and the limit says how much BCH the bot turns into dollars in a day. On chipnet it is what protects the bot: test dollars are free, so anybody can lock some of them, ask for a lot of BCH and let the bot pay. There the bot also fetches the dollars it needs itself. The bot counts from its start, so a restart begins a new day.

Matched orders: before the bot commits a coin or signs, it checks its own signature on the order the server matched, that the contract has the terms of the order's series, starts at a price the oracle signed that is within 1% of the current one, is no larger than the order and pays out to the bot's key, and that the funding transaction puts the exact amount into that contract and costs the bot no more than the order allows. If anything differs it signs nothing and says so in the log.

Keys, signatures, scripts and amounts come from `optn-core`, which is tested byte for byte against libauth and the TypeScript code (`crates/optn-core/tests`).

Dependency note: `ecdsa` 0.17.1 was 3 days old when added (2026-12-12). It is the only non-yanked 0.17 release (0.17.0 was yanked for a P-521 issue that 0.17.1 fixes), it was published by the RustCrypto release workflow, and its `src/` matched the `ecdsa/v0.17.1` tag on GitHub file for file.
