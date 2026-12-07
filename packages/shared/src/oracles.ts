import type { OracleCatalogEntry } from './types.js';

export const DEFAULT_ORACLE_RELAY_URL = 'https://oracles.generalprotocols.com';

/**
 * Supported Bitcoin Cash PriceOracle feed catalog (PriceOracle Spec v1).
 */
export const ORACLE_CATALOG: ReadonlyArray<OracleCatalogEntry> = [
  {
    publicKey: '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818',
    unitCode: 'USD',
    unitName: 'US Dollar',
    pairLabel: 'BCH / USD',
    attestationScaling: 100,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 66_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8712998712999,
    minimumHighLiquidationPriceMultiplier: 1.147710487444609,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1839412800,
  },
  {
    publicKey: '02bb9b3324df889a66a57bc890b3452b84a2a74ba753f8842b06bba03e0fa0dfc5',
    unitCode: 'EUR',
    unitName: 'Euro',
    pairLabel: 'BCH / EUR',
    attestationScaling: 100,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 42_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1839412800,
  },
  {
    publicKey: '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
    unitCode: 'CNY',
    unitName: 'Chinese Yuan',
    pairLabel: 'BCH / CNY',
    attestationScaling: 100,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 320_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1800014400,
  },
  {
    publicKey: '021f8338ccd45a7790025de198a266f252ac43c95bf81d2469feff110beeac89dd',
    unitCode: 'XAU',
    unitName: 'Gold',
    pairLabel: 'BCH / XAU',
    attestationScaling: 100_000,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 16_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1800014400,
  },
  {
    publicKey: '02712c349ebb7555b17bdbbe9f7aad5a337fa4179d0680eec3f6c8d77bac9cfa79',
    unitCode: 'XAG',
    unitName: 'Silver',
    pairLabel: 'BCH / XAG',
    attestationScaling: 1_000,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 14_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1800014400,
  },
  {
    publicKey: '0245a107de5c6aabc9e7b976f26625b01474f90d1a7d11c180bec990b6938e731e',
    unitCode: 'BTC',
    unitName: 'Bitcoin',
    pairLabel: 'BCH / BTC',
    attestationScaling: 1_000_000,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 4_400_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1839412800,
  },
  {
    publicKey: '038ab22e37cf020f6bbef40111ddc51083a936f0821de56ac01f799cf15b87904d',
    unitCode: 'ETH',
    unitName: 'Ethereum',
    pairLabel: 'BCH / ETH',
    attestationScaling: 100_000,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 14_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1800014400,
  },
  {
    publicKey: '02e82ad82eb88fcdfd02fd5e2e0a67bc6ef4139bbcb63ce0b107a7604deb9f7ce1',
    unitCode: 'INR',
    unitName: 'Indian Rupee',
    pairLabel: 'BCH / INR',
    attestationScaling: 1,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 36_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1800014400,
  },
  {
    publicKey: '02891f242b141f43f0c983ad00a1bebb3578f092d7c7051c5b4415cf80ff609f90',
    unitCode: 'PHP',
    unitName: 'Philippine Peso',
    pairLabel: 'BCH / PHP',
    attestationScaling: 1,
    attestationPeriodMs: 60_000,
    minimumNominalUnits: 100,
    maximumNominalUnits: 36_000_000,
    minimumDurationInSeconds: 7_200,
    maximumDurationInSeconds: 16_416_000,
    minimumLowLiquidationPriceMultiplier: 0.165,
    maximumLowLiquidationPriceMultiplier: 0.8,
    minimumHighLiquidationPriceMultiplier: 1.25,
    maximumHighLiquidationPriceMultiplier: 6,
    hedgeFixedHighLiquidationPriceMultiplier: 10,
    endingTimestamp: 1800014400,
  },
];

export const USD_ORACLE_PUBLIC_KEY = ORACLE_CATALOG[0].publicKey;

/**
 * Catalog entries for OPTN-operated BCH/USD oracles, in priority order
 * (primary first, then backups). Each key must be a separate signer: two
 * signers sharing one key could sign two prices under one sequence.
 */
export function buildOptnUsdOracleEntries(
  publicKeys: ReadonlyArray<string>,
  endingTimestamp: number,
): OracleCatalogEntry[] {
  const template = ORACLE_CATALOG.find((o) => o.unitCode === 'USD');
  if (!template) throw new Error('USD oracle template missing from catalog');
  const seen = new Set(ORACLE_CATALOG.map((o) => o.publicKey.toLowerCase()));
  return publicKeys.map((raw) => {
    const publicKey = raw.trim().toLowerCase();
    if (!/^(02|03)[0-9a-f]{64}$/.test(publicKey)) {
      throw new Error(`Invalid OPTN oracle public key: ${raw}`);
    }
    if (seen.has(publicKey)) {
      throw new Error(`Duplicate oracle public key: ${raw}`);
    }
    seen.add(publicKey);
    return { ...template, publicKey, endingTimestamp };
  });
}

/** Oracle priority for new contracts: OPTN keys first, GP's public catalog last. */
export function buildOracleCatalog(
  optnEntries: ReadonlyArray<OracleCatalogEntry>,
): OracleCatalogEntry[] {
  return [...optnEntries, ...ORACLE_CATALOG];
}

export function getOracleByPublicKey(publicKey: string): OracleCatalogEntry | undefined {
  const normalized = publicKey.trim().toLowerCase();
  return ORACLE_CATALOG.find((o) => o.publicKey.toLowerCase() === normalized);
}

export function getOracleByCode(unitCode: string): OracleCatalogEntry | undefined {
  const normalized = unitCode.trim().toUpperCase();
  return ORACLE_CATALOG.find((o) => o.unitCode === normalized);
}

/**
 * Time kept free between a contract's maturity and the oracle's committed
 * `endingTimestamp`. AnyHedge v0.12 maturation needs the first price message
 * signed on/after maturity, so the oracle must still be signing after it.
 */
export const ORACLE_ENDING_SAFETY_MARGIN_SECONDS = 3 * 86_400;

/** Latest maturity timestamp (unix seconds) that can still settle via `payout`. */
export function getLatestSafeMaturityTimestamp(
  entry: Pick<OracleCatalogEntry, 'endingTimestamp'>,
  marginSeconds: number = ORACLE_ENDING_SAFETY_MARGIN_SECONDS,
): number {
  return entry.endingTimestamp - marginSeconds;
}

export function assertMaturityBeforeOracleEnding(
  entry: Pick<OracleCatalogEntry, 'endingTimestamp' | 'unitCode'>,
  maturityTimestamp: number,
  marginSeconds: number = ORACLE_ENDING_SAFETY_MARGIN_SECONDS,
): void {
  const latest = getLatestSafeMaturityTimestamp(entry, marginSeconds);
  if (maturityTimestamp > latest) {
    throw new Error(
      `${entry.unitCode} oracle stops signing at ${new Date(entry.endingTimestamp * 1000).toISOString()}; ` +
        `contract maturity must be on or before ${new Date(latest * 1000).toISOString()}.`,
    );
  }
}

/** True when a contract of `minimumDurationSeconds` started now could still settle. */
export function isOracleOpenForNewContracts(
  entry: Pick<OracleCatalogEntry, 'endingTimestamp' | 'minimumDurationInSeconds'>,
  nowSeconds: number,
  marginSeconds: number = ORACLE_ENDING_SAFETY_MARGIN_SECONDS,
): boolean {
  return (
    nowSeconds + entry.minimumDurationInSeconds <=
    getLatestSafeMaturityTimestamp(entry, marginSeconds)
  );
}
