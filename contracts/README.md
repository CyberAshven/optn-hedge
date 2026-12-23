# Offer covenant

`offer.template.cash` is the CashScript source of the OPTN Hedge on-chain offer. `npm run build` puts the AnyHedge v0.12 bytecode from `vendor/anyhedge-contracts` into it, compiles it with the pinned `cashc` and writes `offer.artifact.json` and `packages/shared/src/generated/offerCovenant.ts`. `npm run check` recompiles and fails when the committed output differs.

The compiler lives in this folder with its own lockfile because it needs a newer libauth than the app. It is not used at runtime.

```bash
cd contracts
npm ci --ignore-scripts
npm run check
```

The tests are in `packages/shared/src/__tests__/offerCovenant.test.ts` (every spending path in the BCH 2026 VM, one unit on both sides of each limit) and `packages/shared/src/__tests__/vectors.test.ts` (300 random contracts of the vendored AnyHedge library). `crates/optn-core` is held to the same files.

It was also run on chipnet on 2026-12-22 against real nodes: two offers matched with a partial fill ([4e517473…](https://chipnet.imaginary.cash/tx/4e5174731e9ee98ad654ea883c37931ce04529bd38a468acf244eeb100c3eab1)), a take by the market maker, a partial take of a long offer, a cancel, a refund of an expired offer that needed no signature ([50ee9bde…](https://chipnet.imaginary.cash/tx/50ee9bde81ce4848e6964a53137161ac1715f0a9e72c3fb1898dc3a4da1e6012)), and a contract opened by the covenant that then settled at maturity ([90df3995…](https://chipnet.imaginary.cash/tx/90df3995fdc7cc233c989395616f07d9218682be5f32e210c1123ff60d51f72d)).

The format and the rules are described in [docs/onchain-offers.md](../docs/onchain-offers.md).

The covenant has not had an outside audit.
