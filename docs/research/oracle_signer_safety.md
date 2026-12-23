# Operating a single-key BCH Schnorr price oracle for AnyHedge v0.12 safely (failover, key custody, path to threshold signing), as of Dec 2026

Local sources read (repo `CyberAshven/optn-hedge`, vendored copies at commit `cfdec5f`, 2026-12-08):
- Contract: `vendor/anyhedge-contracts/contracts/v0.12/contract.cash` (cited below as **[v0.12 L<n>]**, n = line number)
- PriceOracle spec: `vendor/priceoracle-specification/README.md` (cited as **[Spec]**; upstream: [gitlab.com/GeneralProtocols/priceoracle/specification](https://gitlab.com/GeneralProtocols/priceoracle/specification), which returned HTTP 200 on 2026-12-08)
- Signer: `apps/oracle/src/signer.ts` as it was at that commit (cited as **[signer.ts L<n>]**). The bugs listed below were fixed on the same day, and `crates/optn-server/src/oracle/signer.rs` took its place on 2026-12-24.
- AnyHedge whitepaper: `vendor/anyhedge-whitepaper/anyhedge.md` (cited as **[WP L<n>]**)
- libauth type docs: `node_modules/@cashscript/utils/node_modules/@bitauth/libauth/build/lib/crypto/secp256k1-types.d.ts` (cited as **[libauth d.ts]**)
- GP PriceOracle library/client signing code: `vendor/priceoracle-library/lib/data.ts` L526-545, `vendor/priceoracle-client/src/oracle-packed-message.ts` L85, L104-128

---

## Q1. Equivocation: what can a counterparty do if the oracle signs two different messages with the same price sequence, and what operational rules prevent it?

### Takeaway
v0.12 checks only that two oracle-signed messages have **consecutive content (price) sequences**, that the previous one is timestamped before maturity, and that the settlement one is at/after start and either at/after maturity or outside the liquidation bounds. It never checks message sequence, uniqueness, or that timestamps increase. Any fork in the signed history (two hot signers, a restored backup, a rolled-back state file) therefore gives whoever broadcasts first a choice of several valid settlement prices. One wrong out-of-bounds print can liquidate a contract, and that cannot be undone. Prevent it with exactly one writer, a write-ahead log that is fsynced before signing, idempotent re-signing of logged bytes, refusing to start on missing state, and timestamps that never go backwards and are checked against the clock.

### Cited Findings
**What the contract actually checks (payout path)**
- `payout` takes `settlementMessage`, `settlementSignature`, `previousMessage`, `previousSignature`. It needs `tx.inputs.length == 1` and both `checkDataSig(..., oraclePublicKey)`. It requires **no signature from Short or Long**, so anyone who holds two qualifying signed messages can build the payout transaction. — [v0.12 L55-74]
- Content sequence is read from bytes 8..12. It requires `previousSequence > 0` and `settlementSequence - 1 == previousSequence`. Nothing reads or checks `messageSequence` (bytes 4..8). — [v0.12 L77-87]
- `previousTimestamp < maturityTimestamp` is required. The code comment says this makes the message "the first" on/after maturity: "This means that *if* the current message is on/after maturity, it is the first." That holds only if each content sequence has one message and timestamps never decrease. — [v0.12 L90-94]
- There is **no check that settlementTimestamp ≥ previousTimestamp** and **no maximum gap** between the two timestamps. — [v0.12 L90-132] (absence verified by reading the whole function)
- Settlement requires `settlementTimestamp >= startTimestamp` and (`settlementTimestamp >= maturityTimestamp` OR the clamped price is not within `[low+1, high]`). The price is clamped to `[lowLiquidationPrice, highLiquidationPrice]` before payout math, so payouts stay bounded. — [v0.12 L97-132]
- `oraclePublicKey` is a constructor parameter, fixed when the contract is created. — [v0.12 L23]
- `mutualRedeem` requires `enableMutualRedemption` and both parties' signatures. — [v0.12 L41-52]

**What the spec and whitepaper say**
- Spec requirement: "An oracle must never produce more than one message with the same sequence numbers… must both be unique over the oracle's lifetime." Sequence numbers let services detect "suspected manipulation (multiple different messages with same oracle sequence number)." Breaking any requirement "should be considered a violation and the oracle should not be used until the situation is properly addressed." — [Spec "Requirements", "Unique message production", "Sequenced message production"]
- Spec "Robust storage": "an oracle should store produced messages immediately and the storage should have strong persistence and retrieval guarantees." — [Spec "Recommendations"]
- Spec failure recovery: after an outage the oracle "does not naively resume operation". It confirms what it already produced from "internal storage, external indexers, backups", then rolls forward. — [Spec "Failure recovery"]
- Whitepaper "Oracle dispute": "an oracle may sign two messages for the same time period". Also: "An oracle that double-signs should be considered compromised, and discouraged from further use." — [WP L555-558, L614]
- libauth `signMessageHashSchnorr` (used by GP's PriceOracle library and by `OracleData.signMessage`) uses **deterministic RFC6979 nonces** with extra data `"Schnorr+SHA256  "`. Signing the exact same bytes twice gives the same signature. — [libauth d.ts L242-256]; [priceoracle-library/lib/data.ts L542-545]

**OPTN signer.ts as written (bugs relevant to equivocation)**
- `signPrice` reads `lastPriceSequence + 1` and `lastMessageSequence + 1` (L164-165), then `await`s `createPriceMessage` and `signMessage` (L167-173), and only then writes the new counters to state (L185-187). Two overlapping calls (for example a scheduler tick plus an HTTP-triggered sign) can both read the same `priceSeq` and sign **two different messages with the same sequence**. There is no mutex or serial queue. — [signer.ts L154-195]
- `init()` silently starts from sequence 0 if the state file is missing (`ENOENT`), or if the stored `publicKeyHex` does not match. With the same key, a lost or deleted state file means **re-signing sequences 1..N**, which is total equivocation. — [signer.ts L82-101]
- `persist()` writes a temp file and renames it, but never calls `fsync` on the file or the directory. In-memory counters advance before `persist()` runs. If `persist()` throws, the process keeps running with counters ahead of disk. — [signer.ts L109-114, L185-193]
- `nextTimestamp()` = `max(now, lastTimestamp)`, so timestamps never go backwards while state survives. Even an `explicitTimestamp` is clamped. Forward clock jumps are not checked. — [signer.ts L116-119]
- History is cut to `maxHistory` (default 200) in the only stored copy. — [signer.ts L65, L189-191]
- Metadata type codes do not match the spec. signer.ts publishes -51='BCH', -52='USD', -53=scaling, -54=period [signer.ts L122-129]. In the spec, -51 is SOURCE_NAME, -52 SOURCE_WEBSITE, -53 SOURCE_NUMERATOR_UNIT_NAME, -54 SOURCE_NUMERATOR_UNIT_CODE, ATTESTATION_SCALING is **-6** and ATTESTATION_PERIOD is **-7**. No -5 ENDING_TIMESTAMP is published. — [Spec "Appendix → Metadata Types"]

### Inferences (worked from the contract code)
- **Attack A: liquidation with a forked print.** Before maturity, any oracle-signed pair (seq k-1 with ts < M, seq k with ts ≥ start) liquidates the contract if the price at seq k is out of bounds. If a standby, restored, or buggy signer ever signs seq k with an out-of-bounds price (stale feed, scaling bug, a different source), the side that benefits broadcasts it immediately, with no signature from the other party. This works **even if the canonical feed never left the bounds**. Pairs can also mix branches: branch B's seq k-1 can be paired with branch A's seq k, because only the content sequence and the signature are checked. The number of usable pairs grows with the overlap between branches.
- **Attack B: picking the maturity price after a rollback.** Suppose branch A crossed maturity M at seq m, and a restore rolled the signer back to seq S0 < m, after which branch B re-signs seqs S0+1… with real (later) timestamps. If B runs after M, then for every k in (S0, m], the pair (A_{k-1}, ts < M; B_k, ts ≥ M) passes `previousTimestamp < maturityTimestamp` and `onOrAfterMaturity`. That gives up to m − S0 extra valid maturity prices. Same-branch pairs (B_{k-1}, B_k) also qualify wherever B crosses M. Whoever broadcasts first picks the price that pays them best, which turns maturity into a free option or a race.
- **Attack C: a non-monotonic clock on one branch.** If timestamps along sequences go M−5, M+1, M−2, M+3 (clock stepped back without the `max()` guard, for example after state loss), there are two valid maturity pairs (seq 2 and seq 4). Never-decreasing timestamps along content sequence are a safety property, not just good practice. A **forward** clock jump is equally dangerous: one message with ts ≥ M signed before real maturity matures every contract with that M, at the current price, early.
- **Sequence holes are not a safe "skip-ahead" fix.** If seq k is never published, the pair (k-1, k+1) fails `settlementSequence - 1 == previousSequence`. For any contract with ts_{k-1} < M ≤ ts_{k+1}, no valid maturity pair exists ((k+1, k+2) fails `previousTimestamp < M`). That contract can then only exit by mutual redemption. So the usual "after an uncertain restore, jump the counter by 10,000" trick from other systems is **unsafe for AnyHedge**. In signer.ts, a failed `persist()` followed by continued signing creates exactly this kind of permanent hole.
- **Rules that prevent equivocation:**
  1. **Single writer.** One process on one host holds the key and the counter. Serialise `signPrice` behind a mutex or queue. No hot-standby signer ever has a live key.
  2. **Write-ahead intent with the full message bytes.** Before signing, durably record the exact 16-byte message (ts, msgSeq, priceSeq, price) with `fsync(file)` and `fsync(dir)`. Sign. Durably record the signature. Only then release it to relays. Because libauth nonces are deterministic, recovery **re-signs the logged bytes**, which reproduces the identical signature. A crash between steps can then never produce a different message for the same sequence, even if the first signature leaked.
  3. **Halt on any persistence error.** Exit the process; never keep signing with counters only in memory.
  4. **Refuse to start without state.** Refuse when the state file is missing or the key does not match, unless an explicit, logged "genesis" flag is given. On start, set next seq = max(local WAL, max seq seen on every relay and indexer) + 1 and ts ≥ max published ts. Check this against [Spec "Failure recovery"]'s list (internal storage, external indexers, backups).
  5. **Never restore a signer from a backup snapshot and resume blindly.** Restoring a VM or disk snapshot is the classic rollback. Treat restored state as stale until it has been reconciled against relays.
  6. **Monotonic, sanity-checked time.** Keep `max(now, last)`. Also refuse to sign if the system clock is more than X seconds ahead of independent references (several NTP/Roughtime sources, or the median time of recent BCH blocks), or if it jumped by more than Y since the last message.
  7. **Append-only archive.** Keep every signed message forever, separately from the trimmed "recent" list. Settlement services need the pair around maturity, possibly long after it.
  8. **Public equivocation monitor.** Watch relays for two different messages with the same content sequence. On detection, publish a notification (marker 0) and stop the feed.

### Gaps
- No GP document was found that describes their internal signer architecture (single writer, WAL, HSM). UNVERIFIED how GP actually prevents double-signing.
- The behaviour of BCH mempool double-spend policy (first-seen, DSProofs) in a settlement race was not researched here.

---

## Q2. What happens to contracts if the oracle stops for hours, days, or forever? What did GP promise about oracle lifetime?

### Takeaway
A pause of any length is safe for the contract mechanics: the first price message after the pause pairs with the last one before it, because only sequence continuity is checked, not elapsed time. But liquidations are missed during the pause, and maturity settles at the first price after the pause. If the oracle **never** signs another message timestamped at or after maturity, the contract can only be exited by mutual redemption, which needs it to be enabled and both parties to cooperate. Otherwise the funds stay locked. GP's live USD oracle publishes a rolling ENDING_TIMESTAMP (metadata -5) that it pushes forward roughly every six months.

### Cited Findings
- Maturity needs a pair where previous ts < M ≤ settlement ts, with consecutive content sequences. There is no upper bound on `settlementTimestamp - previousTimestamp`. — [v0.12 L86-94, L121-132]
- The price used for payout is clamped to the liquidation bounds, so payouts stay valid and bounded even if the price moved far during a pause. — [v0.12 L105, L143-144]
- Mutual redemption is the escape hatch. It is enabled per contract (`enableMutualRedemption`) and needs both parties' signatures. "It can be useful for example in the case of a funding error." — [v0.12 L38-52]
- Whitepaper: "If there is an oracle message that allows a liquidation, then the contract can be liquidated". Parties "should employ automated services that watch oracle price feeds and execute redemptions for them." — [WP L575-580]
- Spec "Minimum message production": "An oracle must always produce at least one price message for each Attestation period." Breaking it counts as a violation. — [Spec]
- Spec outage recovery: roll forward "from the last published message until the current time, producing and publishing intermediate price messages in chronological order". Use historical data if available, otherwise a "linear transition from the last known price to the current price". — [Spec "Operational outage"]
- Spec metadata: -4 STARTING_TIMESTAMP and -5 ENDING_TIMESTAMP ("Unix timestamp at which users can expect the oracle to stop reliably producing price messages"). — [Spec Appendix]
- Spec notification message: marker 0, for example "The signing key has been compromised". — [Spec "Oracle notification messages"]
- **GP practice (live data, fetched 2026-12-08):** [GP oracle 02d09db0…2818 metadata query](https://oracles.generalprotocols.com/api/v1/oracleMessages?publicKey=02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818&minMetadataType=-8&maxMetadataType=-1&count=20) returns a series of type -5 (ENDING_TIMESTAMP) messages. Decoded locally (publish date → promised end):
  - 2023-09-19 → 2024-05-31
  - 2024-03-03 → 2024-09-30
  - 2024-07-03 → 2025-03-31
  - 2024-11-12 → 2025-11-15
  - 2025-05-22 → 2026-05-15
  - 2025-11-06 → 2027-01-15
  - 2026-05-23 → 2027-04-15
  - 2026-10-08 → **2028-04-15**
  The same response also contains -8 (OPERATOR_HASH) and -2 (website) messages.
- The [GP oracle list endpoint](https://oracles.generalprotocols.com/api/v1/oracles) showed GP oracles still active on 2026-12-07 (for example 02d09db0…: maxMessageSequence 1,959,924; maxMessageTimestamp 1796682391 = 2026-12-07). [oracles.cash](https://oracles.cash/) is a JavaScript monitoring dashboard ("Oracle and Relay Monitoring Dashboard") with no static text.

### Inferences
- **Hours or days:** no lock, but (a) contracts whose bounds were crossed and recovered during the pause are not liquidated, and (b) contracts that matured during the pause settle at the first price after it. If the operator backfills per the spec, the first backfilled message with ts ≥ M becomes the maturity price. With linear interpolation that price is synthetic. With historical data it is closer to fair. Either way, keep the sequence continuous and never let timestamps decrease below the last published ts.
- **Forever:** contracts with M after the last message are stuck unless mutual redemption is used. Anyone holding the key can "resurrect" the feed years later, and the first message after M settles. So a **Shamir/threshold backup of the oracle key**, plus a public record of the last sequence and timestamp, is the long-term liveness guarantee for existing contracts. The resurrection must continue from exactly last seq + 1 (see Q1).
- OPTN should publish -4/-5 metadata and roll -5 forward the way GP does. Matching/UI should refuse new contracts whose maturity falls after the oracle's current ENDING_TIMESTAMP, minus a safety margin.

### Gaps
- No GP prose policy page stating an explicit lifetime commitment, or what happens on the end date, was found. The -8 OPERATOR_HASH points to a policy document I did not retrieve. UNVERIFIED.
- Whether the AnyHedge library or settlement services enforce ENDING_TIMESTAMP when proposing contracts: UNVERIFIED.

---

## Q3. Which failover models are safe for a single-key oracle?

### Takeaway
Safe: (1) many **relay/mirror** hosts serving the same signed messages; (2) a **cold standby** that only becomes the signer after fenced handoff of the exact sequence and timestamp state. Unsafe: two live signers. Moving to a **different oracle key** helps only new contracts, because `oraclePublicKey` is baked into each existing contract.

### Cited Findings
- Spec relay delivery: "allows service providers to host and redistribute Oracle Messages… create redundancy of both the data and access". Relays "should only relay each unique message once" (ZeroMQ port 7085). — [Spec "Relay"]
- Spec "Host isolation": sign "from a host isolated from the public delivery of messages… allows for scalability and redundancy of the message distribution infrastructure." — [Spec "Recommendations"]
- Spec "Isolated signing key": one key per feed only. — [Spec]
- `oraclePublicKey` is a constructor argument and both `checkDataSig` calls use it. — [v0.12 L23, L73-74]
- Whitepaper: contract upgrades apply "for all new constructions", with no central contract to migrate. — [WP L598]
- DLC multi-oracle spec gives as one benefit "a better environment for contract updates to a new oracle should one of the oracles being used announce that it will become unresponsive or has lost control of its keys". This is a multi-oracle-at-creation design, not a fallback for single-oracle contracts. — [dlcspecs MultiOracle.md](https://raw.githubusercontent.com/discreetlogcontracts/dlcspecs/master/MultiOracle.md)

### Inferences
- **Relay mirrors (safe):** relays never sign. Any number can serve the same `{message, publicKey, signature}`. Use several providers and networks. Clients verify signatures, so a malicious relay can only withhold, not forge.
- **Cold standby handoff (procedure):**
  1. Fence the primary: power it off, or revoke its key unseal, or physically detach its HSM/token. Use STONITH-style fencing, not just a lease timeout.
  2. Take the primary's WAL if reachable. Otherwise use max seq and ts across all relays and indexers.
  3. If the primary's WAL has an intent record with no published signature, re-sign the **logged bytes** (deterministic). Never write a new message for that sequence.
  4. Start the standby at seq = max + 1, ts ≥ max published ts, with the same key.
  5. Publish a notification (marker 0) describing the failover.
  A lease service (etcd/consul) alone is not enough, because a paused primary can wake up after its lease has expired.
- **Different key:** only for new contracts. Existing contracts still need messages under the old key. This is why threshold signing, which keeps one group key while rotating or replacing operators (Q6), is the real failover answer for existing contracts.

### Gaps
- No GP- or community-published runbook for oracle signer failover was found. UNVERIFIED.

---

## Q4. Key management: can HSMs, cloud KMS, or Ledger produce BCH Schnorr datasigs?

### Takeaway
No major cloud KMS supports secp256k1 Schnorr: AWS and Google offer **ECDSA only** on secp256k1. A largely overlooked option: `OP_CHECKDATASIG` still accepts strict-DER, low-S **ECDSA** signatures of any length other than 64 bytes, so a KMS ECDSA signature over SHA256(message) should verify in the v0.12 contract. However, GP's PriceOracle client tooling verifies **Schnorr only**, so this would break ecosystem compatibility. For BCH Schnorr itself, use an isolated or air-gapped signer host.

### Cited Findings
- AWS KMS: key spec `ECC_SECG_P256K1` ("commonly used for cryptocurrency") supports only signing algorithm `ECDSA_SHA_256`. — [AWS KMS key spec reference](https://docs.aws.amazon.com/kms/latest/developerguide/asymmetric-key-specs.html)
- Google Cloud KMS: `EC_SIGN_SECP256K1_SHA256` = "ECDSA on the Secp256k1 Curve with a SHA-256 digest", at software, HSM and single-tenant HSM levels. No Schnorr on secp256k1 is listed. — [Google Cloud KMS algorithms](https://cloud.google.com/kms/docs/algorithms)
- BCH Schnorr upgrade: "all 64-byte signatures passed to OP_CHECKDATASIG/VERIFY will be processed as Schnorr signatures". By implication, other lengths stay ECDSA. — [2019-05-15 Schnorr spec](https://upgradespecs.bitcoincashnode.org/2019-05-15-schnorr/)
- OP_CHECKDATASIG: the sig "must follow the strict DER encoding… and the S-value… must be at most the curve order divided by 2". The sig is verified "with respect to the raw single-SHA256 hash of <msg>". — [OP_CHECKDATASIG spec](https://upgradespecs.bitcoincashnode.org/op_checkdatasig/)
- GP PriceOracle client verifies with `secp256k1.verifySignatureSchnorr`, and its signing uses `signMessageHashSchnorr(sha256(message))`. — [priceoracle-client/src/oracle-packed-message.ts L85, L122-128]; [priceoracle-library/lib/data.ts L542-545]
- Ledger's device crypto SDK has `cx_ecschnorr_sign_no_throw` with a `CX_ECSCHNORR_BIP0340` mode, so a custom device app can do secp256k1 Schnorr variants. — [Ledger developer docs (llms-full.txt)](https://developers.ledger.com/llms-full.txt)
- Ledger's BCH support comes through a separate Bitcoin Cash app used with Electron Cash. A public fork of app-bitcoin-legacy for a BCH-protocol chain lists "Signing: ECDSA, SIGHASH_ALL | SIGHASH_FORKID". — [Ledger support: Electron Cash](https://support.ledger.com/article/360009676633-zd); [app-bitcoin-cash-ii README](https://github.com/BitcoincashII/app-bitcoin-cash-ii)

### Inferences
- **KMS ECDSA path (needs testing; contract-valid in principle):**
  - Call KMS Sign with `MessageType=DIGEST` and digest = SHA256(16-byte message).
  - Normalise S to low-S (s → n−s if s > n/2). AWS does not guarantee low-S (UNVERIFIED).
  - Make sure the DER length is never exactly 64 bytes, or it would be parsed as Schnorr. ECDSA DER is normally 70-72 bytes; a 64-byte DER is astronomically unlikely but should be rejected, and the message re-signed with a fresh nonce.
  - Costs: (a) breaks the GP PriceOracle client and relays, which verify Schnorr; (b) about 7-8 more bytes per sig in the settlement transaction; (c) AnyHedge library fee and size estimates may assume 64-byte datasigs (UNVERIFIED); (d) whether CashScript's `datasig` type enforces 64 bytes is UNVERIFIED (the v0.12 comment says "64 B", but the VM opcode accepts DER).
  - ECDSA nonces from a KMS are not deterministic, so re-signing a logged message gives a **different but equally valid signature over the same bytes**. That is not equivocation, because the message content is identical.
- **Practical BCH Schnorr mitigations:**
  - Dedicated minimal signer host (air-gapped or one-way link), no inbound network.
  - Price inputs arrive over a narrow authenticated channel; signed output is pushed one way to relays (Spec "Host isolation").
  - Key encrypted at rest and unsealed by an operator or TPM at boot. Disk snapshots disabled (rollback hazard, Q1). WAL on a separate, fsync-honouring device.
  - Shamir-split cold backup of the key for resurrection (Q2).
  - libauth's deterministic RFC6979 nonces with the `Schnorr+SHA256` tag remove the risk of a weak RNG leaking the key ([libauth d.ts L242-256]).

### Gaps
- YubiHSM 2 algorithm list could not be fetched (pages returned 404 or JS-only). From prior knowledge it has secp256k1 ECDSA and Ed25519 EdDSA but no secp256k1 Schnorr. UNVERIFIED.
- Whether any Ledger `cx_ecschnorr` mode matches BCH's construction (Jacobi-symbol R, 33-byte pubkey prefix, untagged SHA256): UNVERIFIED. A custom app would likely be needed.
- AWS CloudHSM / Azure Key Vault secp256k1 Schnorr support not checked. UNVERIFIED (expected: none).

---

## Q5. BCH Schnorr specifics (for signer and threshold implementers)

### Takeaway
BCH Schnorr (May 2019) is an (R,s) Schnorr scheme on secp256k1 with `e = SHA256(r ‖ compressed P ‖ m) mod n` (97-byte input, untagged). R's y-coordinate must have **Jacobi symbol 1** (be a quadratic residue). Signatures are 64 bytes. For `checkDataSig`, m = SHA256(message). It is **not** BIP340: BIP340 uses x-only 32-byte keys, tagged hashes and **even-y** R and P.

### Cited Findings
- "Uses (R, s) Schnorr variant… pubkey-prefixing… The Y coordinate is uniquely reconstructed from r by choosing the quadratic residue. Unlike the currently proposed BIP-Schnorr, we use full public keys… which makes the resulting signatures from the algorithms incompatible." — [BCH Schnorr spec](https://upgradespecs.bitcoincashnode.org/2019-05-15-schnorr/)
- Verification: "Let BP be the 33-byte encoding of P as a compressed point… Compute integer e = H(Br | BP | m) mod n… H() takes the SHA256 hash of its 97-byte input". Compute R' = sG − eP; fail if infinity, if x(R') ≠ r, or "if the Jacobi symbol of the Y coordinate of R' is not 1". Also fail if r ≥ p or s ≥ n. — [same]
- Signing guidance: "R = k'G where k' = ±k, the sign chosen so that the Y coordinate of R has Jacobi symbol 1… s = k' + ex mod n". — [same]
- "all 64-byte signatures passed to OP_CHECKDATASIG/VERIFY will be processed as Schnorr signatures". The extra SHA256 of the message is kept for OP_CHECKDATASIG. — [same]
- OP_CHECKDATASIG verifies against "the raw single-SHA256 hash of <msg>". — [OP_CHECKDATASIG spec](https://upgradespecs.bitcoincashnode.org/op_checkdatasig/)
- BIP340 instead uses `has_even_y(R)`, x-only `lift_x` keys, and `e = hash_BIP0340/challenge(bytes(r) ‖ bytes(P) ‖ m)`. Its rationale says an earlier draft used the quadratic-residue rule and dropped it for performance reasons. — [BIP340](https://raw.githubusercontent.com/bitcoin/bips/master/bip-0340.mediawiki)

### Inferences
- Signer test vectors must check that signatures verify under libauth `verifySignatureSchnorr` with the 33-byte compressed key. A BIP340 library such as `@noble/secp256k1` schnorr would produce **invalid** BCH datasigs.

### Gaps
- None material.

---

## Q6. Threshold signing that yields ONE BCH Schnorr signature (FROST, MuSig2), and the alternatives

### Takeaway
FROST (RFC 9591, or the BIP-445 draft for BIP340) and MuSig2 (BIP327) both output one ordinary Schnorr signature under one group public key. That means **v0.12 needs no contract change**: `oraclePublicKey` is just the group key, and FROST share refresh or repair lets operators rotate while the key, and therefore existing contracts, stays the same. Neither standard ciphersuite produces BCH signatures as-is. You need a custom ciphersuite with an untagged SHA256 challenge over (32-byte r ‖ 33-byte compressed P ‖ SHA256(msg)), and nonces negated when y(R) is a non-residue instead of when it is odd. No BCH-specific FROST implementation was found. The alternatives are on-chain m-of-n verification in a forked contract (new audit, incompatible tooling) or DLC-style multi-oracle constructions.

### Cited Findings
- RFC 9591: FROST is a "two-round" threshold Schnorr protocol. Ciphersuites include "FROST(secp256k1, SHA-256)". The challenge is `H2(SerializeElement(group_commitment) || SerializeElement(group_public_key) || msg)`. Security sections cover "Nonce Reuse Attacks" and "Removing the Coordinator Role". Nonces combine 32 fresh random bytes with the secret. — [RFC 9591](https://www.rfc-editor.org/rfc/rfc9591.txt)
- A secondary source says RFC 9591's secp256k1 suite uses full-point keys and nonces, RFC 9380 hash-to-field hashes and 65-byte signatures, "not BIP-340 signatures". It describes BIP-445 as the BIP340-compatible FROST. — [OpenAgents book ch102 (secondary)](https://github.com/OpenAgentsInc/openagents/blob/main/books/bitcoin/ch102-frost-threshold-signatures.md)
- BIP-445 "FROST Signing Protocol for BIP340 Signatures": Status Draft, Assigned 2026-01-30, Version 0.14.0; repository last pushed 2026-12-05. On signing: "Let k1 = k1', k2 = k2' if has_even_y(R), otherwise let k1 = −k1', k2 = −k2'". The group key Q is handled with `g = −1` if Q has odd y. — [siv2r/bip-frost-signing README](https://raw.githubusercontent.com/siv2r/bip-frost-signing/master/README.md); [GitHub API repo metadata](https://api.github.com/repos/siv2r/bip-frost-signing)
- BIP327 MuSig2 is n-of-n. `NonceGen` "must have access to a high-quality random generator… k1 and k2 must not be derived deterministically". Signers are stateful (they must store secnonce). — [BIP327](https://raw.githubusercontent.com/bitcoin/bips/master/bip-0327.mediawiki)
- ZF FROST: `frost-core` is ciphersuite-generic, with a `frost-secp256k1-tr` (Taproot/BIP340) crate. It supports trusted-dealer and distributed key generation, **share repair**, and **share refresh** that "can be used to refresh the shares of the participants or to remove a participant". In 2-of-3, two participants can help a third recover, "or they could issue a new share to move to a 2-of-4 group". — [ZF FROST repo](https://github.com/ZcashFoundation/frost); [ZF FROST Book](https://frost.zfnd.org/frost.html); [frost-secp256k1-tr README](https://raw.githubusercontent.com/ZcashFoundation/frost/main/frost-secp256k1-tr/README.md)
- BCH community: a 2021 bitcoincashresearch.org thread "Key Aggregation for Schnorr Signatures" asked about this exact use case ("making M-of-N validated oracle messages more compact"). It lists only a bchd MuSig implementation post and Blockstream's MuSig article as resources, with no FROST implementation. — [BCR topic 335](https://bitcoincashresearch.org/raw/335)
- A 2026 BCR post advertises "UltrafastSecp256k1" with "FROST partial verification" and "MuSig2/FROST-related infrastructure", described as BIP-340-related, not BCH-Schnorr-specific. It is an unaudited third-party project. — [BCR search "frost"](https://bitcoincashresearch.org/search.json?q=frost) (topic 1811)
- On-chain multi-oracle on BCH: Riften Labs' Moria oracle contract stores oracles.cash prices in NFT commitments. `aggregated.cash` "takes 3 other oracle contracts as input and publishes the median price", and can be chained ("median of median"). — [BCR topic 1252](https://bitcoincashresearch.org/raw/1252)
- DLC multi-oracle spec: n-of-n through point addition; "reduce the threshold (t-of-n) case to a combination of many t-of-t constructions"; numeric outcomes allow bounded disagreement (`maxErrorExp`, `minSupportExp`). "no change in behavior is required of oracles". — [dlcspecs MultiOracle.md](https://raw.githubusercontent.com/discreetlogcontracts/dlcspecs/master/MultiOracle.md)
- Whitepaper: "To minimize the impact of these attacks, AnyHedge contracts may make use of multiple oracles." — [WP L553]

### Inferences
- **Changes for a BCH ciphersuite (FROST or MuSig2):**
  1. Challenge: e = SHA256(x(R) as 32 bytes ‖ cbytes(P) 33 bytes ‖ m) mod n, untagged, with m = SHA256(16-byte oracle message).
  2. R normalisation: replace `has_even_y(R)` with `jacobi(y(R)) == 1`. If it is not 1, every signer negates its nonce(s), exactly like BIP-445's k1/k2 negation.
  3. Group key: BCH commits to the full compressed P, so no even-y negation of the key or shares is needed. This is simpler than BIP340 (g = 1 always).
  4. Output (r, s) as 64 bytes.
  
  The RFC 9591 `H2` (domain-separated hash-to-field) is incompatible, so this is a **custom, non-standard ciphersuite**. That means custom test vectors (cross-checked against libauth `verifySignatureSchnorr`) and its own review or audit. It could be built on ZF `frost-core`'s generic ciphersuite trait, but whether the trait exposes a hook for the R-parity rule is UNVERIFIED.
- **Threshold signing does not remove equivocation risk by itself.** If two disjoint quorums can form (2t ≤ n), two coordinators could get different messages signed for the same sequence. Require t > n/2, and make **every signer** keep its own durable per-sequence record and refuse to sign a second distinct message for any content sequence (or a timestamp lower than its last). Equivocation then needs at least 2t − n faulty signers.
- **Nonces:** FROST and MuSig2 require fresh random, stateful nonces (unlike libauth's deterministic single-signer path). Nonce-reuse defences (secnonce erased after use, no VM snapshots) become critical.
- **Agreeing on content:** signers must agree on the exact (ts, msgSeq, priceSeq, price) before round 2. In practice a coordinator proposes and each signer checks the price against its own sources within a tolerance before contributing a share. That gives price validation by threshold, not just key custody.
- **Forked m-of-n `checkDataSig` contract:** 2-of-3 would add pubkeys (+66 B in constructor data) and 2× more message/signature pairs per payout (+160 B per extra oracle: 2 × (16 B msg + 64 B sig)). It would need an agreed shared sequence and timestamp space, or median logic. It is a new contract, so it needs a new audit, and the GP AnyHedge library and settlement services would not recognise it. FROST keeps v0.12 untouched, which is strongly preferable.

### Gaps
- No existing BCH-Schnorr FROST or MuSig2 implementation found. bchd's MuSig (2020-era) was referenced but not inspected; whether it outputs BCH-format signatures is UNVERIFIED.
- The exact RFC 9591 secp256k1 H2 definition was not extracted (secondary source only).
- Bitcoin ABC, Electron Cash, Flowee and libauth have no threshold Schnorr signing that I could confirm. UNVERIFIED (not searched individually).

---

## Q7. Circuit breakers: Pyth and Chainlink guidance, and what the signer should do when sources disagree

### Takeaway
Industry guidance is to check staleness, widen or pause when confidence degrades, and update on heartbeat or deviation triggers. For an AnyHedge oracle, **not signing** when sources disagree is mechanically safe. The contract checks only content-sequence continuity, not time gaps, so a pause cannot break existing contracts. Signing one bad print, by contrast, can irreversibly liquidate contracts. Not signing does breach the PriceOracle "minimum message production" requirement, so announce it and recover per the spec.

### Cited Findings
- Pyth: "check Pyth Pro prices for staleness… avoid accidentally using a stale price". "If price updates stall or confidence intervals widen beyond acceptable thresholds, pause new position openings or switch to conservative pricing instead of reusing stale executable prices." "When the ratio of confidence to price exceeds a threshold, widen spreads or cap the maximum trade size." SDK `getPriceNoOlderThan()` returns None or reverts on stale data. Pyth also warns about adversarial selection: submitters pick which valid signed update to use. — [Pyth best practices](https://docs.pyth.network/price-feeds/best-practices)
- Chainlink: aggregators update "only when the Deviation Threshold or Heartbeat Threshold triggers an update… The first condition that is met triggers an update". Deviation = off-chain value deviates beyond threshold from on-chain value; Heartbeat = a set time since the last update. — [Chainlink decentralized data model](https://docs.chain.link/architecture-overview/architecture-decentralized-model)
- Chainlink: "Circuit breakers… monitor data feeds for unexpected scenarios such as stale prices, drastic price changes, or prices approaching a predetermined min/max threshold… pause or halt contract functionality". For single-source feeds, "detect stale, delayed, missing, or unexpected values… compare the feed against independent references, enforce value bounds or caps, and define fallback or pause behavior". — [Chainlink selecting data feeds](https://docs.chain.link/data-feeds/selecting-data-feeds)
- Contract facts behind "skip is safe": settlement needs only `settlementSequence − 1 == previousSequence` [v0.12 L87] and `previousTimestamp < maturityTimestamp` [v0.12 L94]. There is no max-gap or freshness check between the two timestamps [v0.12 L90-132]. Metadata (negative) and notification (0) content sequences cannot be used, because `previousSequence > 0` [v0.12 L81] and consecutiveness forces settlement ≥ 2. — [Spec message types]
- Signer.ts rejects only non-finite or ≤0 scaled prices; there is no deviation, staleness or source-agreement check. — [signer.ts L158-161]
- The spec's minimum-production requirement and roll-forward recovery are quoted in Q2. — [Spec]

### Inferences
- **Claim verified from code:** skipping signing breaks no contract invariant. The next message (seq k+1) pairs with the last (seq k) regardless of elapsed time. What a skip does cost: missed liquidations during the pause, and maturity at the post-pause price (Q2).
- **Never "sign the last good price again" during a halt.** That fabricates a fresh-looking timestamp for a stale price, and that message can become the maturity settlement price. Halting is honest. Backfilling with historical data after recovery is the spec's preferred remedy.
- **Recommended pre-sign gates:**
  1. At least N-of-M independent sources fresh within T seconds (heartbeat-style).
  2. Spread (max−min)/median ≤ X%, analogous to Pyth confidence/price.
  3. Change versus the last signed price ≤ Y% per attestation period, unless confirmed by sources for K consecutive periods, since a single wrong out-of-bounds print liquidates every contract whose bounds it crosses.
  4. Clock sanity (Q1).
  5. If any gate fails: do not sign; publish a notification (marker 0) explaining the halt; alert the operator; on recovery, resume at seq k+1 with monotonic timestamps, and optionally backfill per the spec.
  6. On the matching side, stop opening new contracts while the oracle is halted or confidence is degraded (Pyth's "pause new position openings").
- Pyth's adversarial-selection warning applies even more to AnyHedge after a fork. Without a fork, the pair at maturity is unique; liquidation pairs can still be cherry-picked by timing within the window, which is accepted contract behaviour.

### Gaps
- No GP-specific circuit-breaker policy (what GP oracles do when exchanges disagree) was found. UNVERIFIED.
