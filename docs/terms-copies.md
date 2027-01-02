# Copies of contract terms

Anybody can pay out a hedge contract with two prices that its oracle signed. Besides those they need the terms of the contract, and until the payout the chain shows only a hash of them: the address. The server keeps the terms in its database, and each trader can save them as a file. If nobody has them any more, the coins cannot move, because an early close needs them as well.

So a server that has a key for it copies the terms of every funded contract to public Nostr relays of different operators. Funded means that the server has found the coins and checked them. Without the key nothing is copied, and a server for mainnet does not start with one.

At start and every six hours, a server with the key reads up to the newest 20,000 of its own copies per relay (40 pages of 500, up to 50 chain checks per minute). It skips contracts it already tracks and watches, checks unknown or unwatched ones for a plain coin of the exact funding amount, and takes those over so it can verify their funding and pay them out. Dead contracts whose coins are gone are remembered and not stored.

## What a copy shows, and to whom

The terms are encrypted. That keeps them from those who only read the relays, and from nobody else:

- The address of a contract is public on the chain as soon as it holds coins. Whoever tries every address of the chain can find the copies and open them.
- The payout shows the terms on the chain in any case, and the API of the server lists its contracts to everybody who asks.
- Relays see the network address of the server. All copies of a server have the same author, and the server says which one that is. So everybody can count them and see when each one was made.
- Nothing on a public relay can be taken back. A relay can also throw a copy away at any time, and after 400 days it should.

A copy gives nobody power over the coins, because the contract itself fixes both payouts. Nobody has to trust a copy either: the address is the hash of the terms, and the oracle signed the price that the contract started on.

## Switch it on

Make a key and keep it apart from the database, because it is for the day when that is gone. Put a second copy on another machine.

```bash
(umask 077; openssl rand -hex 32 > /abs/path/terms-key)
```

| Setting | |
| --- | --- |
| `TERMS_KEY_FILE` | The file with the key, 64 hex characters. Empty switches the copies off |
| `NOSTR_RELAYS` | At least three relays, separated by commas: `wss://host[:port][/path]`. Empty means six public ones, each of another operator |

The [chipnet demo](../deploy/chipnet-demo/README.md) passes the key on to its server and reaches only the relays in its `gate.conf`, which are those six. The `docker-compose.yml` in the root of the repository passes neither setting on, so there they do nothing.

With the key a server finds all copies that it ever made, and opens them without knowing any address. Somebody else who has the key can do the same, and can put useless copies in their place. If you lose it, make a new one. The server then makes new copies of the contracts that are still open.

Every minute the server looks for contracts of which a relay has no copy yet, and every six hours each relay has to show all of them again. A copy counts once the relay shows it. A relay that fails is left alone for two minutes, then for four, and never for more than an hour. If it shows more copies than at the visit before, it is two minutes again. The log names the relay and says why.

`termsCopies` in `/api/v1/health` has the number of relays (`relays`), of those whose last visit went well (`answering`), of the funded contracts that are not paid out yet (`contracts`), and of those among them that at least three relays have a copy of (`safe`). `author` is the public key of the author of all copies.

## Format

A copy is an event of kind 30078 ([NIP-78](https://github.com/nostr-protocol/nips/blob/master/78.md)) with two tags:

- `d` is the SHA-256 of `optn-hedge/terms/1/tag:` followed by the address of the contract, in hex. The address is in lower case, with its prefix and in the form without tokens: `bchtest:p…`.
- `expiration` is 400 days after the event was made. The longest contract runs for 190.

When a server makes many copies at once, each fifty of them have a second of their own. So whoever asks for all copies of an author can go back through them with `until`, although a relay shows only some hundred at once.

The content is base64 of 445 bytes:

| Bytes | |
| --- | --- |
| 1 | The version of this format, 1 |
| 12 | The nonce |
| 48 | A key that is new for each event, encrypted for whoever has the address: with the SHA-256 of `optn-hedge/terms/1/key:` followed by the address |
| 48 | The same key, encrypted for the server: with the SHA-256 of `optn-hedge/terms/1/recovery:` followed by the 32 bytes of the server's key |
| 336 | The terms, encrypted with the new key |

Each of the three is encrypted with AES-256-GCM, with that nonce and no additional data, and ends with a tag of 16 bytes. The secret key of the author is the SHA-256 of `optn-hedge/terms/1/author:` followed by the 32 bytes of the server's key.

The terms always have 320 bytes, so that their length says nothing about the contract:

| Bytes | |
| --- | --- |
| 64 | The signature of the oracle under the price that the contract started on |
| 16 | The message with that price |
| up to 238 | The 13 arguments of the AnyHedge v0.12 contract, each of them a push. They are the beginning of its redeem script, up to where the code starts |
| the rest | Zeros. They begin after the 13th push, which can itself end in a zero |

The arguments and the code together are the redeem script, and the address is its hash (P2SH32). Anybody can publish events under the same `d`, thousands of them if they like, and a relay shows only its newest few hundred at once. So ask for the author as well (`authors`) if you know it, because nobody else can publish under that name. In any case take only an event that opens, leads to the address that you look for, and has a starting price with a good signature.

## Settle from the browser

The **Contracts** page includes **Pay out without our server**, which remains reachable on the Contracts page when the server does not answer (and is folded under the unreachable-mainnet screen when `VITE_MAINNET_SERVER_URL` is configured). It can take a contract address (from input, remembered wallet contracts, or a wallet history scan), or a saved contract JSON file:

1. For an address, the browser asks the six public Nostr relays for kind `30078` with `#d = copy_tag(address)` and `authors = [author]` first, using the author remembered from `/api/v1/health` (or the bundled chipnet default, or an optional custom author). If no valid copy comes back, it makes a second unfiltered query by `#d` alone.
2. Decryption happens locally with AES-256-GCM (`@noble/ciphers`), and the Rust WebAssembly core verifies the Nostr event's NIP-01 ID and BIP340 Schnorr signature as well as that the 320-byte terms hash to the exact target address and carry a valid oracle-signed starting price. Contract and payout validity never depend on the relay or saved file; author provenance is checked by the event's BIP340 signature.
3. The browser connects to public Fulcrum WebSocket servers (`wss://`), checks a fixed fork checkpoint header (this detects a wrong BCH fork, not full SPV proof), checks for a plain unspent coin with the exact expected satoshis, and checks a second independent server when available before reporting a contract unfunded or already spent.
4. For an open contract, it scans contiguous oracle price messages from `https://oracles.generalprotocols.com` (or custom oracle relays) starting at the contract's start sequence, caps and deduplicates each page before verifying every signature in WebAssembly, builds the payout transaction, shows a prominent network badge plus both payout amounts and the raw transaction hex, and broadcasts to up to three checkpoint-checked Fulcrum servers when confirmed.

WizardConnect wallet pairing (`wiz://`) carries a single relay host in the URI itself. Because the page no longer overrides `explicitRelayUrls`, `@wizardconnect/core` uses its built-in default relay pair (`wss://relay.riften.net:443` and `wss://relay.cauldron.quest:443`) for redundancy while keeping the canonical `wiz://?p=...&s=...` link format.
