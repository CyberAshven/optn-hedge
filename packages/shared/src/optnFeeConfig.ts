import { binToHex, cashAddressToLockingBytecode } from '@bitauth/libauth';

export const OPTN_HEDGE_FEE_ADDRESS_PLACEHOLDER =
  'DELETE_THIS_SECTION_PUT_ADDRESS_HERE';

/** AnyHedge v0.12 enforces DUST_LIMIT = 1332 satoshis inside addContractFee(). */
export const ANYHEDGE_DUST_LIMIT = 1332n;

const MAX_OPTN_HEDGE_FEE_BPS = 1000n;

export type OptnHedgeFeeRecipient = {
  id: string;
  address: string;
  envKey?: string;
};

export type OptnHedgeFeeConfig = {
  bps: bigint;
  maxUsd: number;
  maxSatoshis: bigint;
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
 * Fee configuration for the OPTN settlement service. The primary fee is
 * General Protocols' exact Settlement Service Fee, estimated through
 * AnyHedgeManager.estimateServiceFee(); the bps value is only a last-resort
 * fallback if the GP estimate endpoint is unreachable. No USD cap is applied.
 */
export const OPTN_HEDGE_FEE_CONFIG: OptnHedgeFeeConfig = {
  bps: 25n,
  maxUsd: 0,
  maxSatoshis: 0n,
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
      // SayoshiNakamario: delete this section and put your bitcoincash: address here later.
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

export function calculateOptnHedgeFeeTotalSatoshis(args: {
  contractCollateralSatoshis: bigint;
  bps: bigint;
  maxUsd: number;
  maxSatoshis: bigint;
  bchUsdPrice?: number | null;
}): bigint {
  const {
    contractCollateralSatoshis,
    bps,
    maxUsd,
    maxSatoshis,
    bchUsdPrice,
  } = args;

  if (bps <= 0n || contractCollateralSatoshis <= 0n) return 0n;

  let total = (contractCollateralSatoshis * bps) / 10_000n;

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
  /**
   * Exact fee total in satoshis (e.g. General Protocols' Settlement Service Fee).
   * When supplied this wins over the local bps calculation.
   */
  totalSatoshis?: bigint;
}): OptnHedgeFeeOutput[] {
  const useEnvOverrides = args.useEnvOverrides ?? args.config === undefined;
  const resolved = resolveOptnHedgeFeeConfig(
    args.config ?? OPTN_HEDGE_FEE_CONFIG,
    useEnvOverrides,
  );
  const active = resolveActiveOptnHedgeRecipients(resolved, false);
  if (active.length === 0) return [];

  const totalSatoshis = args.totalSatoshis ?? calculateOptnHedgeFeeTotalSatoshis({
    contractCollateralSatoshis: args.contractCollateralSatoshis,
    bps: resolved.bps,
    maxUsd: resolved.maxUsd,
    maxSatoshis: resolved.maxSatoshis,
    bchUsdPrice: args.bchUsdPrice,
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
    name: `Settlement Service Fee (${output.id})`,
    description:
      'General Protocols Settlement Service Fee schedule, paid to the OPTN settlement service.',
    address: output.address,
    satoshis: output.valueSatoshis,
  }));
}
