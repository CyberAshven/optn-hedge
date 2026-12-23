# Covenants

The CashScript sources of what OPTN Hedge puts on the chain, and what they compile to:

- `offer.template.cash`: an on-chain offer for a hedge contract. The AnyHedge v0.12 bytecode from `vendor/anyhedge-contracts` is put into it.
- `option.cash`: an option without an oracle.
- `faucet.cash`: gives out test dollars on chipnet.

`npm run build` compiles them with the pinned `cashc` and writes the artifacts and the bytecode that `packages/shared` and `crates/optn-core` use. `npm run check` recompiles and fails when the committed output differs.

The compiler lives in this folder with its own lockfile because it needs a newer libauth than the app. It is not used at runtime.

```bash
cd contracts
npm ci --ignore-scripts
npm run check
```

None of these covenants has had an outside audit.

## The offer

The tests are in `packages/shared/src/__tests__/offerCovenant.test.ts` (every spending path in the BCH 2026 VM, one unit on both sides of each limit) and `packages/shared/src/__tests__/vectors.test.ts` (300 random contracts of the vendored AnyHedge library). `crates/optn-core` is held to the same files.

The offer was also run on chipnet on 2026-12-22 against real nodes: two offers matched with a partial fill ([4e517473…](https://chipnet.imaginary.cash/tx/4e5174731e9ee98ad654ea883c37931ce04529bd38a468acf244eeb100c3eab1)), a take by the market maker, a partial take of a long offer, a cancel, a refund of an expired offer that needed no signature ([50ee9bde…](https://chipnet.imaginary.cash/tx/50ee9bde81ce4848e6964a53137161ac1715f0a9e72c3fb1898dc3a4da1e6012)), and a contract opened by the covenant that then settled at maturity ([90df3995…](https://chipnet.imaginary.cash/tx/90df3995fdc7cc233c989395616f07d9218682be5f32e210c1123ff60d51f72d)).

The format and the rules are described in [docs/onchain-offers.md](../docs/onchain-offers.md).

## The option

The tests are in `apps/web/src/core/options.test.ts`: every function of both kinds in the BCH 2026 VM, each check with a transaction that breaks only that one, and one unit on both sides of each limit. The transactions are the ones the website builds.

It was also run on chipnet on 2026-12-23 through the website and the server: a put and a call that were sold and used ([d42f0972…](https://chipnet.imaginary.cash/tx/d42f0972f2cb69e15ed1f3c3313030db8ad5df6668adf91e26c444150600e311), [e6c3562a…](https://chipnet.imaginary.cash/tx/e6c3562a5fbe92dcaab27fbe95bb39b9a45b563c6d95d7d96bc2dde5cdeaa8d8)), one of each that its writer took back ([adfbd700…](https://chipnet.imaginary.cash/tx/adfbd700746a81c4d1b1d62b06801fc1196dd81e0bc8ecad1d7ba1fc0d90078b), [e7b3adee…](https://chipnet.imaginary.cash/tx/e7b3adee1f1c41a8625392c6fc50157dcb75ef0abe4d09d88688c699af1e4f07)), and one of each that nobody bought and the server sent home without a signature ([018ce815…](https://chipnet.imaginary.cash/tx/018ce815d2d44605bb4f63feef0f4ec098e0754219d30c8ece0b8a1b15106f50), [e2638665…](https://chipnet.imaginary.cash/tx/e2638665b9c81cdf4f24b9e40352a1e265e17ae96d01e3122edbec6762124f22)). One of each was bought and not used, and went home the same way after its end ([08e77ad9…](https://chipnet.imaginary.cash/tx/08e77ad9376a6e2096e6d8a411559f18cc769f673bf84660017094d143678efd), [eb6cddb2…](https://chipnet.imaginary.cash/tx/eb6cddb22e82b9d0762d3e8536514023971e0a343c07a39a05d86cf652215190)).

The format and the rules are described in [docs/options.md](../docs/options.md).
