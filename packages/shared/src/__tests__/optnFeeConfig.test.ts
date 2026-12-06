import { describe, expect, it } from 'vitest';
import {
  ANYHEDGE_DUST_LIMIT,
  OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER,
  OPTN_HEDGE_FEE_CONFIG,
  buildOptnHedgeFeeOutputs,
  calculateOptnHedgeFeeTotalSatoshis,
  resolveActiveOptnHedgeRecipients,
  toAnyHedgeContractFees,
  type OptnHedgeFeeConfig,
} from '../optnFeeConfig.js';

// Neutral test-only addresses (not owned by anyone).
const CYBER_ADDR = 'bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue';
const LIGHT_ADDR = 'bitcoincash:qq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygrg4dtdzf';
const SAYOSHI_TEST_ADDR = 'bitcoincash:qqenxvenxvenxvenxvenxvenxvenxvenxvn254yg3p';

const TEST_CONFIG: OptnHedgeFeeConfig = {
  ...OPTN_HEDGE_FEE_CONFIG,
  recipients: [
    { id: 'CyberAshven', address: CYBER_ADDR },
    { id: 'Lightswarm', address: LIGHT_ADDR },
    { id: 'SayoshiNakamario', address: OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER },
  ],
};

describe('optnFeeConfig (PR #130 multi-output AnyHedge adaptation)', () => {
  it('ships with placeholder recipients and activates them once addresses are configured', () => {
    expect(resolveActiveOptnHedgeRecipients(OPTN_HEDGE_FEE_CONFIG, false)).toEqual([]);
    const active = resolveActiveOptnHedgeRecipients(TEST_CONFIG, false);
    expect(active.map((r) => r.id)).toEqual(['CyberAshven', 'Lightswarm']);
    expect(active[0].address).toBe(CYBER_ADDR);
    expect(active[1].address).toBe(LIGHT_ADDR);
    expect(
      OPTN_HEDGE_FEE_CONFIG.recipients.find((r) => r.id === 'SayoshiNakamario')?.address,
    ).toBe(OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER);
  });

  it('splits evenly across 2 active recipients and preserves remainder', () => {
    const outputs = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 40_000_000n, // 0.4 BCH -> 25 bps = 100,000 sats
      bchUsdPrice: 500, // $1 USD cap = 200,000 sats, so uncapped 100,000 sats applies
      config: TEST_CONFIG,
      useEnvOverrides: false,
    });
    expect(outputs).toHaveLength(2);
    expect(outputs[0].id).toBe('CyberAshven');
    expect(outputs[1].id).toBe('Lightswarm');
    expect(outputs[0].valueSatoshis).toBe(50_000n);
    expect(outputs[1].valueSatoshis).toBe(50_000n);

    const anyhedgeFees = toAnyHedgeContractFees(outputs);
    expect(anyhedgeFees).toHaveLength(2);
    expect(anyhedgeFees[0].name).toBe('Settlement Service Fee (CyberAshven)');
    expect(anyhedgeFees[1].name).toBe('Settlement Service Fee (Lightswarm)');
    expect(anyhedgeFees[0].satoshis).toBe(50_000n);
  });

  it('splits evenly across all 3 recipients once SayoshiNakamario address is filled in', () => {
    const configWithThree: OptnHedgeFeeConfig = {
      ...TEST_CONFIG,
      maxUsd: 0,
      recipients: [
        TEST_CONFIG.recipients[0],
        TEST_CONFIG.recipients[1],
        { id: 'SayoshiNakamario', address: SAYOSHI_TEST_ADDR },
      ],
    };
    const outputs = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 40_000_400n, // 25 bps = 100_001 sats
      config: configWithThree,
      useEnvOverrides: false,
    });
    expect(outputs.map((o) => o.id)).toEqual([
      'CyberAshven',
      'Lightswarm',
      'SayoshiNakamario',
    ]);
    // 100_001 / 3 = 33_333 remainder 2 -> +1 to first two
    expect(outputs[0].valueSatoshis).toBe(33_334n);
    expect(outputs[1].valueSatoshis).toBe(33_334n);
    expect(outputs[2].valueSatoshis).toBe(33_333n);
    expect(
      outputs.reduce((sum, o) => sum + o.valueSatoshis, 0n),
    ).toBe(100_001n);
  });

  it('enforces AnyHedge 1332-sat dust limit and rotates deterministically when below count * 1332', () => {
    // 25 bps of 800,000 sats = 2,000 sats -> >= 1332n, < 2 * 1332n (2664n) -> single rotated output
    const outputsA = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 800_000n,
      rotationSeed: 'offer-alpha',
      config: TEST_CONFIG,
      useEnvOverrides: false,
    });
    const outputsB = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 800_000n,
      rotationSeed: 'offer-alpha',
      config: TEST_CONFIG,
      useEnvOverrides: false,
    });
    expect(outputsA).toHaveLength(1);
    expect(outputsA[0].valueSatoshis).toBe(2000n);
    expect(outputsA[0].id).toBe(outputsB[0].id);

    // Below 1332n -> returns []
    const tooSmall = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: 400_000n, // 25 bps = 1,000 sats < 1332n
      config: TEST_CONFIG,
      useEnvOverrides: false,
    });
    expect(tooSmall).toEqual([]);
  });

  it('applies USD cap and maxSatoshis cap accurately', () => {
    const cappedByUsd = calculateOptnHedgeFeeTotalSatoshis({
      contractCollateralSatoshis: 500_000_000n, // 5 BCH -> 25 bps = 1,250,000 sats
      bps: 25n,
      maxUsd: 1,
      maxSatoshis: 0n,
      bchUsdPrice: 500, // $1 = 200,000 sats
    });
    expect(cappedByUsd).toBe(200_000n);

    const cappedBySats = calculateOptnHedgeFeeTotalSatoshis({
      contractCollateralSatoshis: 500_000_000n,
      bps: 25n,
      maxUsd: 0,
      maxSatoshis: 50_000n,
    });
    expect(cappedBySats).toBe(50_000n);
    expect(ANYHEDGE_DUST_LIMIT).toBe(1332n);
  });

  it('deduplicates identical locking bytecodes and rejects invalid addresses', () => {
    const cfg: OptnHedgeFeeConfig = {
      bps: 25n,
      maxUsd: 0,
      maxSatoshis: 0n,
      recipients: [
        { id: 'A', address: CYBER_ADDR },
        { id: 'DupA', address: CYBER_ADDR },
        { id: 'Bad', address: 'bitcoincash:invalid123' },
        { id: 'NoPrefix', address: 'qq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygrg4dtdzf' },
      ],
    };
    const active = resolveActiveOptnHedgeRecipients(cfg, false);
    expect(active).toHaveLength(1);
    expect(active[0].id).toBe('A');
  });
});
