# Offer covenant

`offer.template.cash` is the CashScript source of the OPTN Hedge on-chain offer. `npm run build` puts the AnyHedge v0.12 bytecode from `vendor/anyhedge-contracts` into it, compiles it with the pinned `cashc` and writes `offer.artifact.json` and `packages/shared/src/generated/offerCovenant.ts`. `npm run check` recompiles and fails when the committed output differs.

The compiler lives in this folder with its own lockfile because it needs a newer libauth than the app. It is not used at runtime.

```bash
cd contracts
npm ci --ignore-scripts
npm run check
```

The tests are in `packages/shared/src/__tests__/offerCovenant.test.ts` (every spending path in the BCH 2026 VM, one unit on both sides of each limit) and `apps/server/src/__tests__/offerDerivation.test.ts` (300 random contracts compared with the vendored AnyHedge library).

The covenant has not had an outside audit.
