# optn-match

Deterministic matching engine for OPTN Hedge premium series. It clears one
oracle-tick-aligned batch auction for one series and reports the fills, the
unfilled remainders and the rejected orders. It is a pure function with no
I/O: anyone holding a published batch input can re-run it and check the
published result byte for byte.

Why batches: a contract starts at a price that the oracle has signed. If
orders were matched as they come in, the quickest could trade against offers
that were made before the price moved. In a batch nobody knows the start
price yet, and being faster brings nothing.

## Model

- An AnyHedge contract's start price is the oracle's signed price at
  creation. Within a series the only negotiated price is the **premium** in
  basis points (`premiumBps`, `i32`). Positive: the short side pays the long
  side at funding. Negative: the long side pays the short side.
- A **series** is `<ORACLE>-<PRODUCT>-<TENOR>`, for example `USD-HEDGE-7D`.
  - `ORACLE`: 2 to 10 characters, uppercase letters or digits, starting with
    a letter (`USD`, `EUR`, `BTC`).
  - `PRODUCT`: `HEDGE`, `LONG_2X`, `LONG_4X`, `SHORT_2X`.
  - `TENOR`: `1D`, `7D`, `30D`, `90D`.
  - Anything else (lowercase, extra segments, unknown values) is rejected.
- Orders for a series are collected during `[tick N, tick N+1)`. The batch
  clears after oracle message N+1 is published; every fill uses message N+1
  as its starting oracle message.
- Every fill becomes one two-party AnyHedge contract. One order can produce
  several fills.

## Limit semantics

- A **short** order accepts any premium `p <= limitPremiumBps`.
- A **long** order accepts any premium `p >= limitPremiumBps`.
- A short and a long can trade when `short.limitPremiumBps >=
  long.limitPremiumBps`.

## Rules

### Batch validation

The whole batch fails with an error when `clearingOracleSequence` is not
`openOracleSequence + 1`, or `clearingOracleMessageHex` is not non-empty,
even-length, lowercase hex.

### Order filtering

`tickMs = clearingOracleTimestamp * 1000`. The stages run in this order. A
stage only sees orders that survived the earlier stages, and each dropped
order is reported once, with the reason of the first stage that dropped it.

1. `invalidField`: any of
   - `id` is not 1 to 128 characters from `[A-Za-z0-9._:-]`;
   - `seriesId` does not parse;
   - `lots` is 0;
   - `traderPubkey` is not 66 lowercase hex characters starting with `02`
     or `03`;
   - `fundingOutpoints` is empty, an entry is not
     `<64 lowercase hex txid>:<vout>` with `vout` a `u32` in decimal
     without leading zeros, or an entry repeats within the order;
   - `signature` is empty, longer than 65536 bytes, or contains anything
     but printable ASCII without spaces. The engine does not verify the
     signature (the server does, and accepts hex, base64 signed messages
     and `proof:<tx hex>`), so it is treated as an opaque token.
2. `wrongSeries`: the series parses but is not the batch series.
3. `duplicateSeq`: all orders sharing a `seq` are dropped.
4. `duplicateId`: for each `id`, the lowest `seq` is kept, the rest are
   dropped.
5. `receivedAfterClearingTick`: `receivedAtMs >= tickMs`. Received at
   `tickMs - 1`: accepted. Received at `tickMs`: dropped.
6. `cancelled`: a cancel with `receivedAtMs < tickMs` drops the order with
   that id. Cancels at or after `tickMs`, and cancels for unknown ids, are
   ignored. Cancels are applied before matching, so they always win.
7. `selfTrade`: walking orders by ascending `seq`, an order is dropped when
   it would cross an earlier kept order of the same trader: a short whose
   limit is `>=` one of their kept long limits, or a long whose limit is
   `<=` one of their kept short limits. Non-crossing quotes on both sides
   (a market maker's bid and ask) are kept, and since two orders of one
   trader can only both fill when they cross, no fill pairs a trader with
   themselves.
8. `fundingOutpointReused`: walking by ascending `seq`, an order that uses
   an outpoint already used by a kept lower-`seq` order is dropped. A
   dropped order does not reserve its outpoints.
9. `lotsOverflow`: walking by ascending `seq`, an order that would push its
   side's total lots above `2^64 - 1` is dropped.

### Clearing premium

Candidates are the distinct `limitPremiumBps` values of the surviving
orders. For a candidate `p`:

- `demand(p)` = total lots of shorts with limit `>= p`
- `supply(p)` = total lots of longs with limit `<= p`
- `volume(p)` = `min(demand(p), supply(p))`

The clearing premium is the candidate with, in order of precedence:

1. the largest `volume`;
2. the smallest `|demand - supply|`;
3. the smallest distance to `previousClearingPremiumBps`, or to 0 when
   there is no previous premium;
4. the lower premium.

If the largest volume is 0, `clearingPremiumBps` is `null` and there are no
fills. Sums use 128-bit integers and premium distances 64-bit integers; no
floating point is used anywhere.

### Allocation

`matchedLots = volume(p)` lots are filled on each side, in priority order:
shorts by limit descending then `seq` ascending, longs by limit ascending
then `seq` ascending. Fills are whole lots; the last order reached can be
filled partially.

So orders strictly better than `p` are filled first, and orders exactly at
`p` on the side with more volume are rationed by time priority (`seq`).
Nothing is shared out pro rata.

Edge case: the tie-breaks can pick a `p` at which the larger side has no
order exactly at `p` (example: shorts 3 @ 100 and 4 @ 100, long 5 @ 50,
no previous premium: `p = 50`). The strictly better orders are then
rationed by the same price-then-time priority.

### Pairing

The filled shorts (limit descending, `seq` ascending) and the filled longs
(limit ascending, `seq` ascending) are walked together. Each overlapping
chunk of lots becomes one fill at premium `p`. On each side, the fill lots
add up to `matchedLots`.

### Output ordering

- `fills`: in pairing order.
- `remaining`: every surviving order with unfilled lots, including orders
  that got no fill, by ascending `seq`.
- `rejected`: by ascending `(seq, orderId, reason)`.

## Canonical encodings

### JSON

Compact JSON: no whitespace, object keys in the order listed below, `null`
for an absent optional value, integers in plain decimal, strings escaped the
way `serde_json` does (`\"`, `\\`, `\b`, `\f`, `\n`, `\r`, `\t`, other
control characters as `\u00XX` with lowercase hex, everything else as raw
UTF-8). `JSON.stringify` produces the same bytes for objects built with the
same key order.

Key order:

- `BatchInput`: `seriesId`, `openOracleSequence`,
  `clearingOracleSequence`, `clearingOracleTimestamp`,
  `clearingOracleMessageHex`, `previousClearingPremiumBps`, `orders`,
  `cancels`
- `Order`: `id`, `seriesId`, `side`, `lots`, `limitPremiumBps`,
  `traderPubkey`, `receivedAtMs`, `seq`, `fundingOutpoints`, `signature`
- `Cancel`: `orderId`, `receivedAtMs`
- `BatchResult`: `seriesId`, `clearingOracleSequence`,
  `clearingOracleMessageHex`, `clearingPremiumBps`, `matchedLots`, `fills`,
  `remaining`, `rejected`, `inputHash`, `resultHash`
- `Fill`: `shortOrderId`, `longOrderId`, `shortTraderPubkey`,
  `longTraderPubkey`, `lots`, `premiumBps`
- `Remaining`: `orderId`, `lots`
- `Rejection`: `orderId`, `reason`

Input objects with unknown keys are refused.

`u64` values above `2^53 - 1` do not survive a plain `JSON.parse` in
JavaScript. Keep `lots`, `seq` and sequences below that bound, or use a
BigInt-aware JSON parser.

### inputHash

SHA-256, lowercase hex, of the canonical JSON of the input after sorting:

- `orders` by `seq` ascending, ties broken by comparing each order's own
  canonical JSON bytes;
- `cancels` by `orderId` (byte-wise) then `receivedAtMs`, ascending.

The input hash covers every order and cancel as received, including those
that end up rejected or ignored.

### resultHash

SHA-256, lowercase hex, of the canonical JSON of the result with
`resultHash` set to the empty string `""`.

### Signing digests

A signing message is an ASCII domain tag followed by fields. Each field is
its byte length as a 4-byte big-endian unsigned integer, followed by the
bytes. Strings are UTF-8, exactly as given. Integers are ASCII decimal, no
leading zeros, no `+`, `-` for negative values. The digest is SHA-256 of the
message.

Order: tag `OPTN-HEDGE-ORDER-V1`, then the fields

1. `id`
2. `seriesId`
3. `side` (`short` or `long`)
4. `lots`
5. `limitPremiumBps`
6. `traderPubkey` (the hex string, not decoded)
7. number of funding outpoints
8. each funding outpoint string, in the order given

`receivedAtMs`, `seq` and `signature` are not covered: the server assigns
the first two, and the signature is over this digest.

Cancel: tag `OPTN-HEDGE-CANCEL-V1`, then one field, `orderId`. A cancel
covers only the order id, so order ids should be unique per trader over
time (for example 128 random bits in hex), otherwise an old cancel could be
replayed against a new order with the same id.

Example (from `tests/digest-vectors.json`): the order `ord-0001`, short,
5 lots, limit -12 bps, in `USD-HEDGE-7D`, with two outpoints, has digest
`062cde3aac2639b4feb953583eb88f2d31b25a912c315ed1df570e862521ee23`.

## CLI

```
optn-match clear < batch-input.json > batch-result.json
optn-match order-digest < order.json
```

- `clear` reads one `BatchInput` from stdin and writes the `BatchResult` to
  stdout, exit code 0. On any error it writes `{"error":"<message>"}` to
  stdout and exits with code 1.
- `order-digest` reads one order. `seq`, `receivedAtMs` and `signature` may
  be present and are ignored. It writes the lowercase hex digest. Errors are
  reported as for `clear`.

The binary reads stdin and writes stdout only.

## Test vectors

`tests/vectors/*.json` each hold `{ "name", "input", "expected" }`, where
`input` is a `BatchInput` and `expected` the exact `BatchResult`. The Rust
tests check every vector for exact equality and for independence from the
order of `orders` and `cancels`. Other implementations can use the same
files.

`tests/digest-vectors.json` holds order and cancel signing messages and
digests.

## Building

From the repository root:

```
cargo build --locked --release -p optn-match
cargo test --locked
```
