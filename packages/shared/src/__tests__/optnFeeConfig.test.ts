import { CashAddressType, encodeCashAddress } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import {
  ANYHEDGE_DUST_LIMIT,
  OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER,
  OPTN_HEDGE_FEE_CONFIG,
  buildOptnHedgeFeeOutputs,
  calculateOptnHedgeFeeTotalSatoshis,
  estimateSettlementFeeSatoshis,
  resolveActiveOptnHedgeRecipients,
  toAnyHedgeContractFees,
  type OptnHedgeFeeConfig,
} from '../optnFeeConfig.js';

function makeSyntheticCashAddress(fillByte: number): string {
  const res = encodeCashAddress({
    prefix: 'bitcoincash',
    type: CashAddressType.p2pkh,
    payload: new Uint8Array(20).fill(fillByte),
  });
  if (typeof res === 'string') throw new Error(res);
  return res.address;
}

const ADDR_A = makeSyntheticCashAddress(0x11);
const ADDR_B = makeSyntheticCashAddress(0x22);
const ADDR_C = makeSyntheticCashAddress(0x33);

const TWO_RECIPIENT_CONFIG: OptnHedgeFeeConfig = {
  ...OPTN_HEDGE_FEE_CONFIG,
  recipients: [
    { id: 'CyberAshven', address: ADDR_A },
    { id: 'Lightswarm', address: ADDR_B },
    { id: 'SayoshiNakamario', address: OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER },
  ],
};

describe('OPTN Hedge local settlement fee engine', () => {
  it('defaults to env-driven placeholders with no hardcoded addresses and no USD cap', () => {
    expect(OPTN_HEDGE_FEE_CONFIG.bps).toBe(0n);
    expect(OPTN_HEDGE_FEE_CONFIG.maxUsd).toBe(0);
    expect(OPTN_HEDGE_FEE_CONFIG.maxSatoshis).toBe(0n);
    expect(
      resolveActiveOptnHedgeRecipients(OPTN_HEDGE_FEE_CONFIG, false),
    ).toEqual([]);
  });

  it('computes the local duration-based settlement fee schedule accurately with zero external calls', () => {
    // 1 BCH hedge at $400/BCH -> nominalUnits = 40000 ($400.00), shortInput = 1 BCH, longInput = 1 BCH
    const startPrice = 40_000n;
    const nominalUnits = 40_000;
    const longInput = 100_000_000n;

    const fee2h = estimateSettlementFeeSatoshis({
      nominalUnits,
      startPrice,
      longInputInSatoshis: longInput,
      durationInSeconds: 7_200,
    });
    const fee1d = estimateSettlementFeeSatoshis({
      nominalUnits,
      startPrice,
      longInputInSatoshis: longInput,
      durationInSeconds: 86_400,
    });
    const fee7d = estimateSettlementFeeSatoshis({
      nominalUnits,
      startPrice,
      longInputInSatoshis: longInput,
      durationInSeconds: 604_800,
    });
    const fee30d = estimateSettlementFeeSatoshis({
      nominalUnits,
      startPrice,
      longInputInSatoshis: longInput,
      durationInSeconds: 2_592_000,
    });
    const fee180d = estimateSettlementFeeSatoshis({
      nominalUnits,
      startPrice,
      longInputInSatoshis: longInput,
      durationInSeconds: 15_552_000,
    });

    // Expressed as % of 1 BCH short collateral:
    expect(Number(fee2h) / 1e6).toBeCloseTo(0.036, 2);
    expect(Number(fee1d) / 1e6).toBeCloseTo(0.11, 2);
    expect(Number(fee7d) / 1e6).toBeCloseTo(0.26, 2);
    expect(Number(fee30d) / 1e6).toBeCloseTo(0.5, 2);
    expect(Number(fee180d) / 1e6).toBeCloseTo(1.11, 1);

    expect(fee2h).toBeLessThan(fee1d);
    expect(fee1d).toBeLessThan(fee7d);
    expect(fee7d).toBeLessThan(fee30d);
    expect(fee30d).toBeLessThan(fee180d);
  });

  it('splits the local duration fee evenly across 2 active recipients while skipping placeholder', () => {
    const outputs = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 200_000_000n,
      nominalUnits: 40_000,
      startPrice: 40_000n,
      longInputInSatoshis: 100_000_000n,
      durationInSeconds: 86_400,
      config: TWO_RECIPIENT_CONFIG,
      useEnvOverrides: false,
    });

    expect(outputs).toHaveLength(2);
    expect(outputs.map((o) => o.id)).toEqual(['CyberAshven', 'Lightswarm']);
    // 1 day hedge on 1 BCH -> 110,000 sats split 55,000 / 55,000
    expect(outputs[0].valueSatoshis).toBe(55_000n);
    expect(outputs[1].valueSatoshis).toBe(55_000n);

    const anyhedgeFees = toAnyHedgeContractFees(outputs);
    expect(anyhedgeFees[0].name).toBe('OPTN Settlement Service Fee');
    expect(anyhedgeFees[1].name).toBe('OPTN Settlement Service Fee');
  });

  it('splits across all 3 recipients with remainder preservation once SayoshiNakamario is set', () => {
    const threeConfig: OptnHedgeFeeConfig = {
      ...OPTN_HEDGE_FEE_CONFIG,
      recipients: [
        { id: 'CyberAshven', address: ADDR_A },
        { id: 'Lightswarm', address: ADDR_B },
        { id: 'SayoshiNakamario', address: ADDR_C },
      ],
    };
    const outputs = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 200_000_000n,
      totalSatoshis: 100_001n,
      config: threeConfig,
      useEnvOverrides: false,
    });
    expect(outputs.map((o) => o.id)).toEqual([
      'CyberAshven',
      'Lightswarm',
      'SayoshiNakamario',
    ]);
    expect(outputs[0].valueSatoshis).toBe(33_334n);
    expect(outputs[1].valueSatoshis).toBe(33_334n);
    expect(outputs[2].valueSatoshis).toBe(33_333n);
  });

  it('enforces 1332-sat dust limit and deterministically rotates below count * 1332', () => {
    const outputsA = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 10_000_000n,
      totalSatoshis: 2_000n,
      rotationSeed: 'offer-seed-1',
      config: TWO_RECIPIENT_CONFIG,
      useEnvOverrides: false,
    });
    const outputsB = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 10_000_000n,
      totalSatoshis: 2_000n,
      rotationSeed: 'offer-seed-1',
      config: TWO_RECIPIENT_CONFIG,
      useEnvOverrides: false,
    });
    expect(outputsA).toHaveLength(1);
    expect(outputsA[0].valueSatoshis).toBe(2_000n);
    expect(outputsA[0].id).toBe(outputsB[0].id);

    const belowDust = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 10_000_000n,
      totalSatoshis: 1_000n,
      config: TWO_RECIPIENT_CONFIG,
      useEnvOverrides: false,
    });
    expect(belowDust).toEqual([]);
    expect(ANYHEDGE_DUST_LIMIT).toBe(1332n);
  });

  it('supports optional flat bps override, USD cap, and deduplication', () => {
    const flatCapped = calculateOptnHedgeFeeTotalSatoshis({
      contractCollateralSatoshis: 500_000_000n,
      bps: 25n,
      maxUsd: 1,
      maxSatoshis: 0n,
      bchUsdPrice: 500,
    });
    expect(flatCapped).toBe(200_000n);

    const dedupCfg: OptnHedgeFeeConfig = {
      bps: 0n,
      maxUsd: 0,
      maxSatoshis: 0n,
      recipients: [
        { id: 'A', address: ADDR_A },
        { id: 'DupA', address: ADDR_A },
        { id: 'Bad', address: 'bitcoincash:invalid123' },
      ],
    };
    const active = resolveActiveOptnHedgeRecipients(dedupCfg, false);
    expect(active).toHaveLength(1);
    expect(active[0].id).toBe('A');
  });

  it('keeps chipnet (bchtest:) recipients active and drops unknown prefixes', () => {
    const cfg: OptnHedgeFeeConfig = {
      ...OPTN_HEDGE_FEE_CONFIG,
      recipients: [
        { id: 'T', address: 'bchtest:qratgty2xnum0adzje8h7pyat6pf8ccdpsfuv5vqws' },
        { id: 'X', address: 'ecash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue' },
      ],
    };
    expect(resolveActiveOptnHedgeRecipients(cfg, false).map((r) => r.id)).toEqual(['T']);
  });
});
