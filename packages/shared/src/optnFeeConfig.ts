import { binToHex, cashAddressToLockingBytecode } from '@bitauth/libauth';

export const OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER =
  'DELETE_THIS_SECTION_PUT_ADDRESS_HERE';

/** Covenant settlement dust floor (satoshis) enforced inside addContractFee(). */
export const ANYHEDGE_DUST_LIMIT = 1332n;

const MAX_OPTN_HEDGE_FEE_BPS = 1000n;
const SATS_PER_BCH = 100_000_000;

export type OptnHedgeFeeRecipient = {
  id: string;
  address: string;
  envKey?: string;
};

export type OptnHedgeFeeConfig = {
  /** Optional flat bps override. When 0n (default), the local duration-based settlement schedule is used. */
  bps: bigint;
  /** Optional USD cap (0 = uncapped). */
  maxUsd: number;
  /** Optional satoshi cap (0n = uncapped). */
  maxSatoshis: bigint;
  /** Multiplier applied to the local duration-based settlement schedule (default 1.0). */
  feeMultiplier?: number;
  recipients: ReadonlyArray<OptnHedgeFeeRecipient>;
};

export type ActiveOptnHedgeRecipient = {
  id: string;
  address: string;
  lockingBytecode: Uint8Array;
};

export type OptnHedgeFeeOutput = ActiveOptnHedgeRecipient & {
  valueSatoshis: bigint;
};

export type AnyHedgeContractFeeInput = {
  name: string;
  description: string;
  address: string;
  satoshis: bigint;
};

/**
 * Default OPTN Hedge settlement fee configuration.
 * Uses the local duration-based fee schedule with no USD cap and splits
 * fees across active multi-output recipients configured via environment variables.
 */
export const OPTN_HEDGE_FEE_CONFIG: OptnHedgeFeeConfig = {
  bps: 0n,
  maxUsd: 0,
  maxSatoshis: 0n,
  feeMultiplier: 1,
  recipients: [
    {
      id: 'CyberAshven',
      address: OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER,
      envKey: 'OPTN_HEDGE_FEE_RECIPIENT_CYBERASHVEN',
    },
    {
      id: 'Lightswarm',
      address: OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER,
      envKey: 'OPTN_HEDGE_FEE_RECIPIENT_LIGHTSWARM',
    },
    {
      id: 'SayoshiNakamario',
      address: OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER,
      envKey: 'OPTN_HEDGE_FEE_RECIPIENT_SAYOSHINAKAMARIO',
    },
  ],
};

function readEnv(name: string): string | undefined {
  const metaEnv =
    typeof import.meta !== 'undefined'
      ? ((import.meta as ImportMeta & { env?: Record<string, unknown> }).env ?? {})
      : {};
  const nodeEnv =
    typeof process !== 'undefined'
      ? ((process as { env?: Record<string, unknown> }).env ?? {})
      : {};

  const viteValue = metaEnv[name];
  const nodeValue = nodeEnv[name];
  if (typeof viteValue === 'string') return viteValue;
  if (typeof nodeValue === 'string') return nodeValue;
  return undefined;
}

export function resolveOptnHedgeFeeConfig(
  baseConfig: OptnHedgeFeeConfig = OPTN_HEDGE_FEE_CONFIG,
  useEnvOverrides = true,
): OptnHedgeFeeConfig {
  if (!useEnvOverrides) return baseConfig;

  let bps = baseConfig.bps;
  const rawBps =
    readEnv('VITE_OPTN_HEDGE_FEE_BPS') || readEnv('OPTN_HEDGE_FEE_BPS');
  if (rawBps && /^\d+$/.test(rawBps.trim())) {
    const parsed = BigInt(rawBps.trim());
    bps = parsed <= MAX_OPTN_HEDGE_FEE_BPS ? parsed : MAX_OPTN_HEDGE_FEE_BPS;
  }

  let maxUsd = baseConfig.maxUsd;
  const rawMaxUsd =
    readEnv('VITE_OPTN_HEDGE_FEE_MAX_USD') || readEnv('OPTN_HEDGE_FEE_MAX_USD');
  if (rawMaxUsd) {
    const parsedMaxUsd = Number(rawMaxUsd.trim());
    if (Number.isFinite(parsedMaxUsd) && parsedMaxUsd >= 0) {
      maxUsd = parsedMaxUsd;
    }
  }

  let maxSatoshis = baseConfig.maxSatoshis;
  const rawMaxSats =
    readEnv('VITE_OPTN_HEDGE_FEE_MAX_SATS') ||
    readEnv('OPTN_HEDGE_FEE_MAX_SATS');
  if (rawMaxSats && /^\d+$/.test(rawMaxSats.trim())) {
    maxSatoshis = BigInt(rawMaxSats.trim());
  }

  let feeMultiplier = baseConfig.feeMultiplier ?? 1;
  const rawMult =
    readEnv('VITE_OPTN_HEDGE_FEE_MULTIPLIER') ||
    readEnv('OPTN_HEDGE_FEE_MULTIPLIER');
  if (rawMult) {
    const parsedMult = Number(rawMult.trim());
    if (Number.isFinite(parsedMult) && parsedMult >= 0 && parsedMult <= 10) {
      feeMultiplier = parsedMult;
    }
  }

  const recipients = baseConfig.recipients.map((recipient) => {
    const overrideAddress = recipient.envKey
      ? readEnv(`VITE_${recipient.envKey}`) || readEnv(recipient.envKey)
      : undefined;
    return overrideAddress
      ? { ...recipient, address: overrideAddress }
      : recipient;
  });

  return {
    bps,
    maxUsd,
    maxSatoshis,
    feeMultiplier,
    recipients,
  };
}

export function resolveActiveOptnHedgeRecipients(
  config: OptnHedgeFeeConfig = OPTN_HEDGE_FEE_CONFIG,
  useEnvOverrides = true,
): ActiveOptnHedgeRecipient[] {
  const resolved = resolveOptnHedgeFeeConfig(config, useEnvOverrides);
  const seenBytecodeHex = new Set<string>();
  const active: ActiveOptnHedgeRecipient[] = [];

  for (const recipient of resolved.recipients) {
    const trimmed = recipient.address.trim();
    if (!trimmed || trimmed === OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER) {
      continue;
    }
    if (!trimmed.toLowerCase().startsWith('bitcoincash:')) {
      continue;
    }

    const decoded = cashAddressToLockingBytecode(trimmed);
    if (typeof decoded === 'string' || decoded.bytecode.length === 0) {
      continue;
    }

    const bytecodeHex = binToHex(decoded.bytecode);
    if (seenBytecodeHex.has(bytecodeHex)) {
      continue;
    }
    seenBytecodeHex.add(bytecodeHex);
    active.push({
      id: recipient.id,
      address: trimmed,
      lockingBytecode: decoded.bytecode,
    });
  }

  return active;
}

/**
 * 100% local deterministic duration-based settlement service fee schedule
 * (zero external HTTP calls). Matches the duration curve (~0.04% at 2h,
 * ~0.11% at 1d, ~0.18% at 3d, ~0.26% at 7d, ~0.36% at 14d, ~0.50% at 30d,
 * ~0.68% at 60d, ~0.81% at 90d, ~1.11% at 180d on a 1x/2x hedge).
 */
export function estimateSettlementFeeSatoshis(args: {
  nominalUnits: number;
  startPrice: bigint | number;
  longInputInSatoshis: bigint;
  durationInSeconds: number;
  feeMultiplier?: number;
}): bigint {
  const startPriceBig =
    typeof args.startPrice === 'bigint'
      ? args.startPrice
      : BigInt(Math.max(0, Math.round(args.startPrice)));

  const multiplier = args.feeMultiplier ?? 1;
  if (
    !Number.isFinite(args.nominalUnits) ||
    args.nominalUnits <= 0 ||
    startPriceBig <= 0n ||
    !Number.isFinite(args.durationInSeconds) ||
    args.durationInSeconds <= 0 ||
    !Number.isFinite(multiplier) ||
    multiplier <= 0
  ) {
    return 0n;
  }

  const nominalUnitsXSats = BigInt(Math.round(args.nominalUnits * SATS_PER_BCH));
  const nominalSats = nominalUnitsXSats / startPriceBig;
  const durationDays = Math.max(args.durationInSeconds / 86_400, 1 / 24);
  const rawFee =
    (0.000505 * Number(nominalSats) +
      0.000595 * Number(args.longInputInSatoshis)) *
    Math.pow(durationDays, 0.445) *
    multiplier;

  if (!Number.isFinite(rawFee) || rawFee <= 0) return 0n;
  const rounded = BigInt(Math.round(rawFee));
  return rounded < ANYHEDGE_DUST_LIMIT ? 0n : rounded;
}

export function calculateOptnHedgeFeeTotalSatoshis(args: {
  contractCollateralSatoshis: bigint;
  bps: bigint;
  maxUsd: number;
  maxSatoshis: bigint;
  bchUsdPrice?: number | null;
  nominalUnits?: number;
  startPrice?: bigint | number;
  longInputInSatoshis?: bigint;
  durationInSeconds?: number;
  feeMultiplier?: number;
}): bigint {
  const {
    contractCollateralSatoshis,
    bps,
    maxUsd,
    maxSatoshis,
    bchUsdPrice,
  } = args;

  let total = 0n;
  if (bps > 0n) {
    if (contractCollateralSatoshis <= 0n) return 0n;
    total = (contractCollateralSatoshis * bps) / 10_000n;
  } else if (
    args.nominalUnits !== undefined &&
    args.startPrice !== undefined &&
    args.longInputInSatoshis !== undefined &&
    args.durationInSeconds !== undefined
  ) {
    total = estimateSettlementFeeSatoshis({
      nominalUnits: args.nominalUnits,
      startPrice: args.startPrice,
      longInputInSatoshis: args.longInputInSatoshis,
      durationInSeconds: args.durationInSeconds,
      feeMultiplier: args.feeMultiplier,
    });
  } else {
    return 0n;
  }

  if (
    maxUsd > 0 &&
    typeof bchUsdPrice === 'number' &&
    Number.isFinite(bchUsdPrice) &&
    bchUsdPrice > 0
  ) {
    const usdCapNum = Math.round((maxUsd * 1e8) / bchUsdPrice);
    if (Number.isSafeInteger(usdCapNum) && usdCapNum > 0) {
      const usdCapSatoshis = BigInt(usdCapNum);
      if (total > usdCapSatoshis) {
        total = usdCapSatoshis;
      }
    }
  }

  if (maxSatoshis > 0n && total > maxSatoshis) {
    total = maxSatoshis;
  }

  if (total < ANYHEDGE_DUST_LIMIT) return 0n;
  return total;
}

function deterministicRotationIndex(seed: string, count: number): number {
  let hash = 2166136261;
  for (let i = 0; i < seed.length; i += 1) {
    hash ^= seed.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return (hash >>> 0) % count;
}

export function buildOptnHedgeFeeOutputs(args: {
  contractCollateralSatoshis: bigint;
  bchUsdPrice?: number | null;
  rotationSeed?: string;
  config?: OptnHedgeFeeConfig;
  useEnvOverrides?: boolean;
  nominalUnits?: number;
  startPrice?: bigint | number;
  longInputInSatoshis?: bigint;
  durationInSeconds?: number;
  /** Optional explicit total in satoshis overriding both duration schedule and bps. */
  totalSatoshis?: bigint;
}): OptnHedgeFeeOutput[] {
  const useEnvOverrides = args.useEnvOverrides ?? args.config === undefined;
  const resolved = resolveOptnHedgeFeeConfig(
    args.config ?? OPTN_HEDGE_FEE_CONFIG,
    useEnvOverrides,
  );
  const active = resolveActiveOptnHedgeRecipients(resolved, false);
  if (active.length === 0) return [];

  const totalSatoshis =
    args.totalSatoshis ??
    calculateOptnHedgeFeeTotalSatoshis({
      contractCollateralSatoshis: args.contractCollateralSatoshis,
      bps: resolved.bps,
      maxUsd: resolved.maxUsd,
      maxSatoshis: resolved.maxSatoshis,
      bchUsdPrice: args.bchUsdPrice,
      nominalUnits: args.nominalUnits,
      startPrice: args.startPrice,
      longInputInSatoshis: args.longInputInSatoshis,
      durationInSeconds: args.durationInSeconds,
      feeMultiplier: resolved.feeMultiplier,
    });

  if (totalSatoshis < ANYHEDGE_DUST_LIMIT) return [];

  const count = BigInt(active.length);
  if (totalSatoshis >= count * ANYHEDGE_DUST_LIMIT) {
    const base = totalSatoshis / count;
    const remainder = totalSatoshis % count;
    return active.map((recipient, index) => ({
      ...recipient,
      valueSatoshis: base + (BigInt(index) < remainder ? 1n : 0n),
    }));
  }

  const selectedIndex = deterministicRotationIndex(
    args.rotationSeed ?? '',
    active.length,
  );
  return [
    {
      ...active[selectedIndex],
      valueSatoshis: totalSatoshis,
    },
  ];
}

export function toAnyHedgeContractFees(
  outputs: ReadonlyArray<OptnHedgeFeeOutput>,
): AnyHedgeContractFeeInput[] {
  return outputs.map((output) => ({
    name: `OPTN Settlement Service Fee (${output.id})`,
    description:
      'OPTN Hedge duration-based settlement service fee for automated monitoring and on-chain execution.',
    address: output.address,
    satoshis: output.valueSatoshis,
  }));
}
