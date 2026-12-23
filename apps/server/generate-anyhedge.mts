// Writes crates/optn-core/tests/vectors/anyhedge.json: random contracts across the series
// shapes, compiled by the vendored AnyHedge library. Test keys only.
//   node --import tsx apps/server/generate-anyhedge.mts
import fs from 'node:fs';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import { makeTestIdentity, signPriceMessage } from './src/__tests__/fixtures.ts';

let state = 20_261_223;
/** Small deterministic generator, so the file can be made again. */
const pick = (min: number, max: number): number => {
  state = (Math.imul(state, 1_103_515_245) + 12_345) >>> 0;
  return min + Math.floor((state / 2 ** 32) * (max - min + 1));
};

const [oracle, short, long] = [3, 4, 5].map(makeTestIdentity);
const shapes = [
  { lowLiquidationBps: 5_000, highLiquidationBps: 100_000, isSimpleHedge: true },
  { lowLiquidationBps: 5_000, highLiquidationBps: 100_000, isSimpleHedge: false },
  { lowLiquidationBps: 7_500, highLiquidationBps: 100_000, isSimpleHedge: false },
  { lowLiquidationBps: 5_000, highLiquidationBps: 20_000, isSimpleHedge: false },
];
const manager = new AnyHedgeManager();
const contracts: string[] = [];
for (let round = 0; round < 300; round += 1) {
  const startPrice = pick(3_000, 400_000);
  const lots = pick(1, 5_000);
  const durationInSeconds = [86_400, 604_800, 2_592_000, 7_776_000][pick(0, 3)];
  const startTimestamp = 1_790_000_000 + pick(0, 40_000_000);
  const shape = shapes[pick(0, 3)];
  const start = await signPriceMessage(oracle.wif, startTimestamp, 1_000 + round, startPrice);
  const { address, metadata, parameters } = await manager.createContract({
    takerSide: 'short',
    makerSide: 'long',
    nominalUnits: lots * 1_000,
    oraclePublicKey: oracle.publicKeyHex,
    startingOracleMessage: start.messageHex,
    startingOracleSignature: start.signatureHex,
    maturityTimestamp: BigInt(startTimestamp + durationInSeconds),
    lowLiquidationPriceMultiplier: shape.lowLiquidationBps / 10_000,
    highLiquidationPriceMultiplier: shape.highLiquidationBps / 10_000,
    isSimpleHedge: shape.isSimpleHedge ? 1n : 0n,
    shortPayoutAddress: short.address,
    longPayoutAddress: long.address,
    enableMutualRedemption: 1n,
    shortMutualRedeemPublicKey: short.publicKeyHex,
    longMutualRedeemPublicKey: long.publicKeyHex,
  });
  contracts.push(
    JSON.stringify({
      ...shape,
      startPrice,
      lots,
      durationInSeconds,
      startTimestamp,
      shortInput: Number(metadata.shortInputInSatoshis),
      longInput: Number(metadata.longInputInSatoshis),
      payoutSats: Number(parameters.payoutSats),
      minerCost: Number(metadata.minerCostInSatoshis),
      address,
    }),
  );
}
const keys = { oraclePublicKey: oracle.publicKeyHex, shortPublicKey: short.publicKeyHex, longPublicKey: long.publicKeyHex };
const text = `{\n"keys": ${JSON.stringify(keys)},\n"contracts": [\n${contracts.join(',\n')}\n]\n}\n`;
fs.writeFileSync(new URL('../../crates/optn-core/tests/vectors/anyhedge.json', import.meta.url), text);
