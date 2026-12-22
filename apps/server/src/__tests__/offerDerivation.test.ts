import { binToHex, hash160, hexToBin } from '@bitauth/libauth';
import {
  hedgeAmounts,
  hedgePayoutMinerFee,
  hedgeRedeemScript,
  lockingBytecodeToAddress,
  p2sh32LockingBytecode,
} from '@optn-hedge/shared';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import { describe, expect, it } from 'vitest';
import { makeTestIdentity, signPriceMessage } from './fixtures.js';

/** Small deterministic generator so a failure can be replayed. */
function generator(seed: number): (min: number, max: number) => number {
  let state = seed;
  return (min, max) => {
    state = (Math.imul(state, 1_103_515_245) + 12_345) >>> 0;
    return min + Math.floor((state / 2 ** 32) * (max - min + 1));
  };
}

describe('offer covenant derivation equals the AnyHedge library', () => {
  const oracle = makeTestIdentity(3);
  const short = makeTestIdentity(4);
  const long = makeTestIdentity(5);
  const party = (publicKeyHex: string) => ({
    pubkey: publicKeyHex,
    publicKeyHash: hash160(hexToBin(publicKeyHex)),
  });

  it('for 300 random contracts across the series shapes', async () => {
    const manager = new AnyHedgeManager();
    const pick = generator(20_261_222);
    const shapes = [
      { lowLiquidationBps: 5_000, highLiquidationBps: 100_000, isSimpleHedge: true },
      { lowLiquidationBps: 5_000, highLiquidationBps: 100_000, isSimpleHedge: false },
      { lowLiquidationBps: 7_500, highLiquidationBps: 100_000, isSimpleHedge: false },
      { lowLiquidationBps: 5_000, highLiquidationBps: 20_000, isSimpleHedge: false },
    ];
    for (let round = 0; round < 300; round += 1) {
      const price = pick(3_000, 400_000);
      const lots = pick(1, 5_000);
      const durationInSeconds = [86_400, 604_800, 2_592_000, 7_776_000][pick(0, 3)];
      const timestamp = 1_790_000_000 + pick(0, 40_000_000);
      const shape = { nominalUnitsPerLot: 1_000, ...shapes[pick(0, 3)] };
      const start = await signPriceMessage(oracle.wif, timestamp, 1_000 + round, price);
      const data = await manager.createContract({
        takerSide: 'short',
        makerSide: 'long',
        nominalUnits: lots * shape.nominalUnitsPerLot,
        oraclePublicKey: oracle.publicKeyHex,
        startingOracleMessage: start.messageHex,
        startingOracleSignature: start.signatureHex,
        maturityTimestamp: BigInt(timestamp + durationInSeconds),
        lowLiquidationPriceMultiplier: shape.lowLiquidationBps / 10_000,
        highLiquidationPriceMultiplier: shape.highLiquidationBps / 10_000,
        isSimpleHedge: shape.isSimpleHedge ? 1n : 0n,
        shortPayoutAddress: short.address,
        longPayoutAddress: long.address,
        enableMutualRedemption: 1n,
        shortMutualRedeemPublicKey: short.publicKeyHex,
        longMutualRedeemPublicKey: long.publicKeyHex,
      });
      const amounts = hedgeAmounts(shape, BigInt(price), lots);
      const script = hedgeRedeemScript({
        terms: { oraclePublicKey: oracle.publicKeyHex, durationInSeconds },
        amounts,
        startTimestamp: timestamp,
        short: party(short.publicKeyHex),
        long: party(long.publicKeyHex),
      });
      const context = JSON.stringify({ round, price, lots, shape });
      const compiled = await manager.compileContract(data.parameters);
      expect(binToHex(script), context).toBe(compiled.bytecode);
      expect(lockingBytecodeToAddress(p2sh32LockingBytecode(script), 'bitcoincash')).toBe(data.address);
      expect(amounts.shortInput, context).toBe(data.metadata.shortInputInSatoshis);
      expect(amounts.longInput, context).toBe(data.metadata.longInputInSatoshis);
      expect(amounts.payoutSats, context).toBe(data.parameters.payoutSats);
      expect(hedgePayoutMinerFee(script), context).toBe(data.metadata.minerCostInSatoshis);
    }
  }, 120_000);
});
