import { describe, expect, it } from 'vitest';
import {
  calculatePayoutAtPrice,
  computeContractEconomyFromCollateral,
  generatePayoutCurve,
  longLeverageToLowMultiplier,
  protectionToLowMultiplier,
  shortLeverageToHighMultiplier,
} from '../math.js';

describe('AnyHedge v0.12 math', () => {
  it('computes simple hedge (1x short) with USD value stability', () => {
    const startPrice = 40_000; // $400.00 / BCH (scaling 100)
    const eco = computeContractEconomyFromCollateral({
      startPrice,
      mode: 'hedge',
      side: 'short',
      collateralBch: 1,
      lowLiquidationPriceMultiplier: protectionToLowMultiplier(0.25),
      highLiquidationPriceMultiplier: 10,
    });

    expect(eco.isSimpleHedge).toBe(true);
    expect(eco.shortLeverage).toBe(1);
    expect(eco.satsForNominalUnitsAtHighLiquidation).toBe(0n);
    expect(eco.shortInputInSatoshis + eco.longInputInSatoshis).toBe(eco.payoutSats);

    // If BCH drops 10% ($400 -> $360), short payout in USD should remain ~$400
    const { shortPayoutSats, longPayoutSats } = calculatePayoutAtPrice({
      nominalUnitsXSatsPerBch: eco.nominalUnitsXSatsPerBch,
      satsForNominalUnitsAtHighLiquidation: eco.satsForNominalUnitsAtHighLiquidation,
      payoutSats: eco.payoutSats,
      lowLiquidationPrice: eco.lowLiquidationPrice,
      highLiquidationPrice: eco.highLiquidationPrice,
      redeemPrice: 36_000n,
    });
    expect(shortPayoutSats + longPayoutSats).toBe(eco.payoutSats);
    // $400 at $360/BCH = 1.1111 BCH
    expect(Number(shortPayoutSats) / 1e8).toBeCloseTo(eco.nominalUnits / 36_000, 3);
  });

  it('computes leveraged long and leveraged short bounds and payouts', () => {
    const longMult = longLeverageToLowMultiplier(4);
    expect(longMult).toBeCloseTo(0.75, 4);

    const shortHighMult = shortLeverageToHighMultiplier(3);
    expect(shortHighMult).toBeCloseTo(1.5, 4);

    const eco = computeContractEconomyFromCollateral({
      startPrice: 30_000,
      mode: 'short',
      side: 'short',
      collateralBch: 0.5,
      lowLiquidationPriceMultiplier: 0.75,
      highLiquidationPriceMultiplier: shortHighMult,
    });

    expect(eco.isSimpleHedge).toBe(false);
    expect(eco.shortLeverage).toBeCloseTo(3, 1);
    expect(eco.longLeverage).toBeCloseTo(4, 1);
    expect(eco.shortInputInSatoshis + eco.longInputInSatoshis).toBe(eco.payoutSats);

    const curve = generatePayoutCurve({
      nominalUnitsXSatsPerBch: eco.nominalUnitsXSatsPerBch,
      satsForNominalUnitsAtHighLiquidation: eco.satsForNominalUnitsAtHighLiquidation,
      payoutSats: eco.payoutSats,
      lowLiquidationPrice: eco.lowLiquidationPrice,
      highLiquidationPrice: eco.highLiquidationPrice,
      startPrice: eco.startPrice,
      attestationScaling: 100,
      points: 11,
    });
    expect(curve).toHaveLength(11);
  });
});
