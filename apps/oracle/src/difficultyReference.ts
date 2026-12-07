/**
 * BCH-native price reference from block difficulty, after bitcoincashautist,
 * "Research: Block difficulty as a price oracle" (bitcoincashresearch.org/t/1426).
 *
 *   hashes per BCH  = difficulty * WORK_AT_DIFFICULTY_1 / (subsidy + fees)
 *   joules per BCH  = hashes per BCH / (ASIC efficiency in H/J)
 *   USD per BCH     = joules per BCH / 3.6e9 (J per MWh) * USD per MWh
 *
 * ASIC efficiency follows the logistic fit from the January 2026 refit of that
 * post (GH/J). The result is accurate only to a wide band (roughly 0.5x-3x):
 * SHA-256 miners move between BTC and BCH, ASERT lags by hours to days, and the
 * USD-per-MWh input is an assumption. Use it to catch a broken feed, never to
 * settle a contract.
 */

/** Expected hashes for one block at difficulty 1 (2^256 / (max_target + 1)). */
export const WORK_AT_DIFFICULTY_1 = 4_295_032_833;
export const JOULES_PER_MWH = 3.6e9;

export interface AsicEfficiencyCurve {
  /** Asymptote in GH/J. */
  limitGhPerJoule: number;
  /** Logistic steepness per second. */
  steepness: number;
  /** Midpoint, unix seconds. */
  midpointUnixSeconds: number;
}

/** Jan 2026 refit (BCR topic 1426, post #13). */
export const ASIC_EFFICIENCY_FIT_2026: AsicEfficiencyCurve = {
  limitGhPerJoule: 700,
  steepness: 8e-9,
  midpointUnixSeconds: 2_013_379_200,
};

/** Upper-bound curve from the same refit (most efficient hardware). */
export const ASIC_EFFICIENCY_UPPER_2026: AsicEfficiencyCurve = {
  limitGhPerJoule: 700,
  steepness: 8e-9,
  midpointUnixSeconds: 1_959_638_400,
};

export function asicEfficiencyGhPerJoule(
  unixSeconds: number,
  curve: AsicEfficiencyCurve = ASIC_EFFICIENCY_FIT_2026,
): number {
  return (
    curve.limitGhPerJoule /
    (1 + Math.exp(-curve.steepness * (unixSeconds - curve.midpointUnixSeconds)))
  );
}

export interface DifficultySample {
  difficulty: number;
  /** Block reward in BCH (subsidy + fees). */
  rewardBch: number;
  unixSeconds: number;
  height?: number;
}

export interface DifficultyPriceReference {
  mwhPerBch: number;
  usdPerBch: number;
  efficiencyGhPerJoule: number;
  sample: DifficultySample;
  usdPerMwh: number;
}

export function impliedBchUsdFromDifficulty(
  sample: DifficultySample,
  usdPerMwh: number,
  curve: AsicEfficiencyCurve = ASIC_EFFICIENCY_FIT_2026,
): DifficultyPriceReference {
  if (!(sample.difficulty > 0) || !(sample.rewardBch > 0) || !(usdPerMwh > 0)) {
    throw new Error('difficulty, rewardBch and usdPerMwh must be positive');
  }
  const efficiencyGhPerJoule = asicEfficiencyGhPerJoule(sample.unixSeconds, curve);
  const hashesPerBch = (sample.difficulty * WORK_AT_DIFFICULTY_1) / sample.rewardBch;
  const joulesPerBch = hashesPerBch / (efficiencyGhPerJoule * 1e9);
  const mwhPerBch = joulesPerBch / JOULES_PER_MWH;
  return {
    mwhPerBch,
    usdPerBch: mwhPerBch * usdPerMwh,
    efficiencyGhPerJoule,
    sample,
    usdPerMwh,
  };
}

export interface ReferenceBand {
  /** Lowest allowed price / reference ratio. */
  lowFactor: number;
  /** Highest allowed price / reference ratio. */
  highFactor: number;
}

/** Wide on purpose: the model's own error is roughly 0.5x-3x. */
export const DEFAULT_DIFFICULTY_BAND: ReferenceBand = {
  lowFactor: 0.25,
  highFactor: 4,
};

export function isWithinReferenceBand(
  priceUsd: number,
  referenceUsd: number,
  band: ReferenceBand = DEFAULT_DIFFICULTY_BAND,
): boolean {
  if (!(priceUsd > 0) || !(referenceUsd > 0)) return false;
  const ratio = priceUsd / referenceUsd;
  return ratio >= band.lowFactor && ratio <= band.highFactor;
}

export interface BchnRpcOptions {
  url: string;
  username?: string;
  password?: string;
  timeoutMs?: number;
  /** Number of recent blocks to average (smooths per-block ASERT noise). */
  blocks?: number;
}

async function bchnRpc<T>(
  opts: BchnRpcOptions,
  method: string,
  params: unknown[],
): Promise<T> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), opts.timeoutMs ?? 5_000);
  try {
    const headers: Record<string, string> = { 'Content-Type': 'application/json' };
    if (opts.username !== undefined) {
      headers.Authorization = `Basic ${Buffer.from(
        `${opts.username}:${opts.password ?? ''}`,
      ).toString('base64')}`;
    }
    const res = await fetch(opts.url, {
      method: 'POST',
      headers,
      body: JSON.stringify({ jsonrpc: '1.0', id: method, method, params }),
      signal: controller.signal,
    });
    const body = (await res.json()) as { result?: T; error?: { message?: string } | null };
    if (body.error) {
      throw new Error(`BCHN ${method}: ${body.error.message ?? 'error'}`);
    }
    if (body.result === undefined) {
      throw new Error(`BCHN ${method}: empty result (HTTP ${res.status})`);
    }
    return body.result;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Averages difficulty and reward over the last `blocks` blocks from a BCHN
 * node (`getblockcount`, `getblockheader`, `getblockstats`; amounts in BCH).
 */
export async function fetchBchnDifficultySample(
  opts: BchnRpcOptions,
): Promise<DifficultySample> {
  const count = Math.max(1, Math.min(opts.blocks ?? 6, 144));
  const tip = await bchnRpc<number>(opts, 'getblockcount', []);
  let difficultySum = 0;
  let rewardSum = 0;
  let latestTime = 0;
  for (let h = tip; h > tip - count; h -= 1) {
    const header = await bchnRpc<{ difficulty: number; time: number }>(
      opts,
      'getblockheader',
      [h, true],
    );
    const stats = await bchnRpc<{ subsidy: number; totalfee: number }>(
      opts,
      'getblockstats',
      [h, ['subsidy', 'totalfee']],
    );
    difficultySum += header.difficulty;
    rewardSum += stats.subsidy + stats.totalfee;
    latestTime = Math.max(latestTime, header.time);
  }
  return {
    difficulty: difficultySum / count,
    rewardBch: rewardSum / count,
    unixSeconds: latestTime,
    height: tip,
  };
}
