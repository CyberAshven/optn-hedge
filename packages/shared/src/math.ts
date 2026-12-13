import { ANYHEDGE_DUST_LIMIT } from './optnFeeConfig.js';
import type { ContractMode, ContractSide, MatchedContract, PayoutCurvePoint } from './types.js';

export const SATS_PER_BCH = 100_000_000n;
/** Estimated payout transaction miner cost (bytes * 1.0 sat/B for AnyHedge v0.12). */
export const DEFAULT_ESTIMATED_MINER_FEE_SATS = 600n;

/** Value of the contract output in the funding tx: short + long inputs + payout miner cost + dust. */
export function expectedContractOutputSatoshis(
  contract: Pick<
    MatchedContract,
    'shortInputSatoshis' | 'longInputSatoshis' | 'minerCostInSatoshis'
  >,
): bigint {
  return (
    BigInt(contract.shortInputSatoshis) +
    BigInt(contract.longInputSatoshis) +
    BigInt(contract.minerCostInSatoshis) +
    ANYHEDGE_DUST_LIMIT
  );
}

function bigIntMin(a: bigint, b: bigint): bigint {
  return a < b ? a : b;
}

function bigIntMax(a: bigint, b: bigint): bigint {
  return a > b ? a : b;
}

/**
 * Convert a protection percentage (e.g. 0.25 = 25% drop protection) into
 * AnyHedge's lowLiquidationPriceMultiplier (`1 - protection`).
 */
export function protectionToLowMultiplier(protectionFraction: number): number {
  const clamped = Math.min(Math.max(protectionFraction, 0.13), 0.835);
  return Number((1 - clamped).toFixed(6));
}

/**
 * Convert Long leverage (e.g. 3x) into `lowLiquidationPriceMultiplier = 1 - 1 / leverage`.
 */
export function longLeverageToLowMultiplier(leverage: number): number {
  const safeLev = Math.max(leverage, 1.15);
  return Number((1 - 1 / safeLev).toFixed(6));
}

/**
 * Convert Short leverage (e.g. 3x) into `highLiquidationPriceMultiplier = 1 + 1 / (leverage - 1)`.
 */
export function shortLeverageToHighMultiplier(leverage: number): number {
  const safeLev = Math.max(leverage, 1.2);
  return Number((1 + 1 / (safeLev - 1)).toFixed(6));
}

export interface ComputedContractEconomy {
  startPrice: bigint;
  lowLiquidationPrice: bigint;
  highLiquidationPrice: bigint;
  isSimpleHedge: boolean;
  nominalUnits: number;
  nominalUnitsXSatsPerBch: bigint;
  satsForNominalUnitsAtHighLiquidation: bigint;
  satsForNominalUnitsAtLowLiquidation: bigint;
  payoutSats: bigint;
  shortInputInSatoshis: bigint;
  longInputInSatoshis: bigint;
  shortLeverage: number;
  longLeverage: number;
}

/**
 * Solve `nominalUnits` from a user's chosen `collateralBch` on `side` so the user
 * funds approximately `collateralBch`, then apply AnyHedge v0.12 integer math verbatim.
 */
export function computeContractEconomyFromCollateral(args: {
  startPrice: number;
  mode: ContractMode;
  side: ContractSide;
  collateralBch: number;
  lowLiquidationPriceMultiplier: number;
  highLiquidationPriceMultiplier: number;
  minimumNominalUnits?: number;
  maximumNominalUnits?: number;
}): ComputedContractEconomy {
  const startPriceInt = BigInt(Math.max(1, Math.round(args.startPrice)));
  const isSimpleHedge = args.mode === 'hedge';
  const lowLiq = BigInt(
    Math.max(1, Math.round(args.lowLiquidationPriceMultiplier * Number(startPriceInt))),
  );
  const highLiq = BigInt(
    Math.max(
      Number(startPriceInt) + 1,
      Math.round(args.highLiquidationPriceMultiplier * Number(startPriceInt)),
    ),
  );

  // Per 1 nominal unit (scaled by SATS_PER_BCH), compute short & long sats needed.
  const oneUnitXSats = SATS_PER_BCH;
  const highAtOne = isSimpleHedge ? 0n : oneUnitXSats / highLiq;
  const startAtOne = oneUnitXSats / startPriceInt;
  const lowAtOne = oneUnitXSats / lowLiq;

  const shortSatsPerUnit = Number(startAtOne - highAtOne);
  const longSatsPerUnit = Number(lowAtOne - startAtOne);
  const targetSideSats = Math.round(Math.max(0.001, args.collateralBch) * Number(SATS_PER_BCH));
  const satsPerUnit = args.side === 'short' ? shortSatsPerUnit : longSatsPerUnit;

  let nominalUnits = Math.round(targetSideSats / Math.max(1, satsPerUnit));
  const minUnits = args.minimumNominalUnits ?? 100;
  const maxUnits = args.maximumNominalUnits ?? 66_000_000;
  if (nominalUnits < minUnits) nominalUnits = minUnits;
  if (nominalUnits > maxUnits) nominalUnits = maxUnits;

  const nominalUnitsXSatsPerBch = BigInt(Math.round(nominalUnits * Number(SATS_PER_BCH)));
  const satsForNominalUnitsAtHighLiquidation = isSimpleHedge
    ? 0n
    : nominalUnitsXSatsPerBch / highLiq;
  const satsForNominalUnitsAtLowLiquidation = nominalUnitsXSatsPerBch / lowLiq;
  const payoutSats =
    satsForNominalUnitsAtLowLiquidation - satsForNominalUnitsAtHighLiquidation;
  const satsForNominalUnitsAtStart = nominalUnitsXSatsPerBch / startPriceInt;
  const shortInputInSatoshis =
    satsForNominalUnitsAtStart - satsForNominalUnitsAtHighLiquidation;
  const longInputInSatoshis = payoutSats - shortInputInSatoshis;

  const shortLeverage = isSimpleHedge
    ? 1
    : 1 + 1 / (Number(highLiq) / Number(startPriceInt) - 1);
  const longLeverage = 1 / (1 - Number(lowLiq) / Number(startPriceInt));

  return {
    startPrice: startPriceInt,
    lowLiquidationPrice: lowLiq,
    highLiquidationPrice: highLiq,
    isSimpleHedge,
    nominalUnits,
    nominalUnitsXSatsPerBch,
    satsForNominalUnitsAtHighLiquidation,
    satsForNominalUnitsAtLowLiquidation,
    payoutSats,
    shortInputInSatoshis,
    longInputInSatoshis,
    shortLeverage: Number(shortLeverage.toFixed(2)),
    longLeverage: Number(longLeverage.toFixed(2)),
  };
}

/**
 * Exact AnyHedge v0.12 on-chain integer payout math matching
 * `AnyHedgeManager.calculateSettlementOutcome()`.
 */
export function calculatePayoutAtPrice(params: {
  nominalUnitsXSatsPerBch: bigint;
  satsForNominalUnitsAtHighLiquidation: bigint;
  payoutSats: bigint;
  lowLiquidationPrice: bigint;
  highLiquidationPrice: bigint;
  redeemPrice: bigint;
}): { shortPayoutSats: bigint; longPayoutSats: bigint } {
  const clampedPrice = bigIntMax(
    bigIntMin(params.redeemPrice, params.highLiquidationPrice),
    params.lowLiquidationPrice,
  );
  const shortUnsafe =
    params.nominalUnitsXSatsPerBch / clampedPrice -
    params.satsForNominalUnitsAtHighLiquidation;
  const shortPayoutSats = bigIntMax(ANYHEDGE_DUST_LIMIT, shortUnsafe);
  const longUnsafe = params.payoutSats - shortPayoutSats;
  const longPayoutSats = bigIntMax(ANYHEDGE_DUST_LIMIT, longUnsafe);
  return { shortPayoutSats, longPayoutSats };
}

export function generatePayoutCurve(args: {
  nominalUnitsXSatsPerBch: bigint;
  satsForNominalUnitsAtHighLiquidation: bigint;
  payoutSats: bigint;
  lowLiquidationPrice: bigint;
  highLiquidationPrice: bigint;
  startPrice: bigint;
  attestationScaling: number;
  points?: number;
}): PayoutCurvePoint[] {
  const count = args.points ?? 25;
  const minPrice = Math.max(1, Math.floor(Number(args.lowLiquidationPrice) * 0.9));
  const maxCap = Math.min(
    Number(args.highLiquidationPrice),
    Number(args.startPrice) * 2.5,
  );
  const maxPrice = Math.max(minPrice + count, Math.ceil(maxCap * 1.1));
  const step = (maxPrice - minPrice) / (count - 1);

  const curve: PayoutCurvePoint[] = [];
  for (let i = 0; i < count; i += 1) {
    const priceInt = Math.max(1, Math.round(minPrice + i * step));
    const { shortPayoutSats, longPayoutSats } = calculatePayoutAtPrice({
      nominalUnitsXSatsPerBch: args.nominalUnitsXSatsPerBch,
      satsForNominalUnitsAtHighLiquidation:
        args.satsForNominalUnitsAtHighLiquidation,
      payoutSats: args.payoutSats,
      lowLiquidationPrice: args.lowLiquidationPrice,
      highLiquidationPrice: args.highLiquidationPrice,
      redeemPrice: BigInt(priceInt),
    });
    curve.push({
      priceValue: priceInt,
      humanPrice: priceInt / args.attestationScaling,
      shortPayoutSats: shortPayoutSats.toString(),
      longPayoutSats: longPayoutSats.toString(),
      shortPayoutBch: Number(shortPayoutSats) / Number(SATS_PER_BCH),
      longPayoutBch: Number(longPayoutSats) / Number(SATS_PER_BCH),
    });
  }
  return curve;
}
