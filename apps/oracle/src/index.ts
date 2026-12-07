import fs from 'node:fs/promises';
import http from 'node:http';
import path from 'node:path';
import cors from 'cors';
import express, { type Request, type Response } from 'express';
import { hexToBin } from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import { ORACLE_CATALOG, USD_ORACLE_PUBLIC_KEY } from '@optn-hedge/shared';
import {
  loadOracleServerConfig,
  type OracleServerConfig,
} from './config.js';
import {
  fetchBchnDifficultySample,
  impliedBchUsdFromDifficulty,
  type DifficultyPriceReference,
} from './difficultyReference.js';
import {
  BasketError,
  DEFAULT_EXCHANGE_SOURCES,
  aggregateBasket,
  collectBasketInputs,
  makeChainlinkFetcher,
  makePriceOracleFetcher,
  type BasketResult,
  type BasketSources,
  type RejectedObservation,
  type SpotPriceFetcher,
} from './priceFeeds.js';
import {
  OptnPriceOracleSigner,
  type SignedOracleMessageDto,
} from './signer.js';

interface RelayOracleMessage {
  message: string;
  publicKey: string;
  signature: string;
}

interface RelayCacheDisk {
  updatedAtMs: number;
  messagesByPubkey: Record<string, RelayOracleMessage[]>;
}

export interface OptnOracleAppContext {
  app: express.Express;
  server: http.Server;
  config: OracleServerConfig;
  signer: OptnPriceOracleSigner | null;
  pollOnce: () => Promise<void>;
  start: () => Promise<void>;
  stop: () => Promise<void>;
}

/** Returns either a plain price (tests) or a full basket result. */
export type OraclePriceSource = (context: {
  lastSignedPriceUsd: number | null;
  difficultyReferenceUsd: number | null;
}) => Promise<number | BasketResult>;

export function buildBasketSources(config: OracleServerConfig): BasketSources {
  const observations = [...DEFAULT_EXCHANGE_SOURCES.observations];
  if (config.chainlinkRpcUrls.length > 0) {
    observations.push(makeChainlinkFetcher({ rpcUrls: config.chainlinkRpcUrls }));
  }
  if (config.basketIncludeGpOracle && config.upstreamRelayUrl) {
    observations.push(
      makePriceOracleFetcher({
        relayUrl: config.upstreamRelayUrl,
        publicKey: USD_ORACLE_PUBLIC_KEY,
        attestationScaling: 100,
        source: 'gp-oracle-usd',
      }),
    );
  }
  return {
    observations,
    stablecoins: config.basketIncludeStablecoins ? DEFAULT_EXCHANGE_SOURCES.stablecoins : [],
    usdtUsd: config.basketIncludeStablecoins ? DEFAULT_EXCHANGE_SOURCES.usdtUsd : [],
  };
}

export function makeBasketPriceSource(sources: BasketSources): OraclePriceSource {
  return async ({ lastSignedPriceUsd, difficultyReferenceUsd }) => {
    const inputs = await collectBasketInputs(sources);
    return aggregateBasket({
      observations: inputs.observations,
      stablecoinQuotes: inputs.stablecoinQuotes,
      usdtUsdRates: inputs.usdtUsdRates,
      nowMs: Date.now(),
      lastSignedPriceUsd,
      difficultyReferenceUsd,
    });
  };
}

export async function createOptnOracleApp(
  customConfig?: Partial<OracleServerConfig>,
  customPriceSource?: SpotPriceFetcher | OraclePriceSource,
): Promise<OptnOracleAppContext> {
  const config: OracleServerConfig = {
    ...loadOracleServerConfig(),
    ...customConfig,
  };
  const priceSource: OraclePriceSource =
    (customPriceSource as OraclePriceSource | undefined) ??
    makeBasketPriceSource(buildBasketSources(config));

  const relayCache = new Map<string, RelayOracleMessage[]>();
  const relayCachePath =
    config.dataDir === ':memory:'
      ? null
      : path.join(config.dataDir, 'relay-cache.json');

  if (relayCachePath) {
    await fs.mkdir(path.dirname(relayCachePath), { recursive: true });
    try {
      const raw = await fs.readFile(relayCachePath, 'utf8');
      const parsed = JSON.parse(raw) as RelayCacheDisk;
      for (const [pk, msgs] of Object.entries(parsed.messagesByPubkey ?? {})) {
        if (Array.isArray(msgs)) {
          relayCache.set(pk.toLowerCase(), msgs.slice(0, config.maxHistoryPerOracle));
        }
      }
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== 'ENOENT') throw error;
    }
  }

  let signer: OptnPriceOracleSigner | null = null;
  if (config.mode === 'signer') {
    if (!config.privateKeyWif) {
      throw new Error(
        'ORACLE_MODE=signer requires OPTN_ORACLE_PRIVATE_KEY_WIF to be configured.',
      );
    }
    if (!config.endingTimestamp) {
      throw new Error(
        'ORACLE_MODE=signer requires ORACLE_ENDING_TIMESTAMP (unix seconds the oracle commits to keep signing until).',
      );
    }
    signer = new OptnPriceOracleSigner({
      privateKeyWif: config.privateKeyWif,
      dataDir: config.dataDir,
      operatorName: config.operatorName,
      operatorWebsite: config.operatorWebsite,
      attestationScaling: config.attestationScaling,
      attestationPeriodMs: config.pollIntervalMs,
      endingTimestamp: config.endingTimestamp,
      relayServerUrl: config.publicRelayUrl,
      allowFreshStart: config.allowFreshStart,
      maxHistory: config.maxHistoryPerOracle,
    });
    await signer.init();
  }

  let lastUpstreamSyncMs: number | null = null;
  let lastSignerTickMs: number | null = null;
  let lastError: string | null = null;
  let lastBasket: Omit<BasketResult, 'accepted'> & { acceptedSources: string[] } | null = null;
  let lastSkippedReasons: RejectedObservation[] = [];
  let difficultyReference: DifficultyPriceReference | null = null;
  let difficultyFetchedAtMs = 0;

  const refreshDifficultyReference = async (): Promise<void> => {
    if (!config.bchnRpcUrl) return;
    if (Date.now() - difficultyFetchedAtMs < config.difficultyRefreshMs) return;
    try {
      const sample = await fetchBchnDifficultySample({
        url: config.bchnRpcUrl,
        username: config.bchnRpcUser ?? undefined,
        password: config.bchnRpcPassword ?? undefined,
      });
      difficultyReference = impliedBchUsdFromDifficulty(sample, config.difficultyUsdPerMwh);
      difficultyFetchedAtMs = Date.now();
    } catch (error) {
      // Reference is advisory: keep the last value and keep signing.
      lastError = `Difficulty reference: ${error instanceof Error ? error.message : String(error)}`;
    }
  };

  /** Refuse to sign if any relay already has a higher message sequence under our key. */
  const checkPublishedSequences = async (): Promise<void> => {
    if (!signer || config.sequenceCheckUrls.length === 0) return;
    let highest = 0;
    for (const base of config.sequenceCheckUrls) {
      try {
        const res = await fetch(
          `${base}/api/v1/oracleMessages?publicKey=${signer.publicKeyHex}&count=1`,
          { signal: AbortSignal.timeout(5_000) },
        );
        if (!res.ok) continue;
        const data = (await res.json()) as { oracleMessages?: RelayOracleMessage[] };
        const m = data.oracleMessages?.[0];
        if (!m) continue;
        const msg = hexToBin(m.message);
        const ok = await OracleData.verifyMessageSignature(
          msg,
          hexToBin(m.signature),
          hexToBin(signer.publicKeyHex),
        );
        if (!ok) continue;
        const parsed = await OracleData.parseOracleMessage(msg);
        highest = Math.max(highest, parsed.messageSequence);
      } catch {
        // Unreachable relay: nothing to compare against.
      }
    }
    signer.assertNotBehind(highest);
  };

  const persistRelayCache = async (): Promise<void> => {
    if (!relayCachePath) return;
    const obj: Record<string, RelayOracleMessage[]> = {};
    for (const [pk, msgs] of relayCache.entries()) {
      obj[pk] = msgs;
    }
    const payload: RelayCacheDisk = {
      updatedAtMs: Date.now(),
      messagesByPubkey: obj,
    };
    const tmp = `${relayCachePath}.tmp`;
    await fs.writeFile(tmp, JSON.stringify(payload, null, 2), 'utf8');
    await fs.rename(tmp, relayCachePath);
  };

  const syncUpstreamKey = async (publicKey: string): Promise<void> => {
    if (!config.upstreamRelayUrl) return;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 5_000);
    try {
      const url = `${config.upstreamRelayUrl}/api/v1/oracleMessages?publicKey=${encodeURIComponent(
        publicKey,
      )}&count=5`;
      const res = await fetch(url, { signal: controller.signal });
      if (!res.ok) return;
      const data = (await res.json()) as {
        oracleMessages?: RelayOracleMessage[];
      };
      const incoming = data.oracleMessages ?? [];
      if (incoming.length === 0) return;

      const key = publicKey.toLowerCase();
      const existing = relayCache.get(key) ?? [];
      const seen = new Set<string>();
      const merged: RelayOracleMessage[] = [];
      for (const item of [...incoming, ...existing]) {
        if (!item?.message || !item?.signature) continue;
        if (seen.has(item.message)) continue;
        seen.add(item.message);
        merged.push({
          message: item.message,
          publicKey: item.publicKey || publicKey,
          signature: item.signature,
        });
        if (merged.length >= config.maxHistoryPerOracle) break;
      }
      relayCache.set(key, merged);
    } finally {
      clearTimeout(timer);
    }
  };

  const pollOnce = async (): Promise<void> => {
    if (signer && !signer.halted) {
      await refreshDifficultyReference();
      try {
        const latest = signer.getLatestPrice();
        const result = await priceSource({
          lastSignedPriceUsd:
            latest?.priceValue !== undefined
              ? latest.priceValue / config.attestationScaling
              : null,
          difficultyReferenceUsd: difficultyReference?.usdPerBch ?? null,
        });
        const priceUsd = typeof result === 'number' ? result : result.priceUsd;
        if (typeof result !== 'number') {
          const { accepted, ...rest } = result;
          lastBasket = { ...rest, acceptedSources: accepted.map((a) => a.source) };
        }
        await signer.signPrice(priceUsd);
        lastSignerTickMs = Date.now();
        lastSkippedReasons = [];
        lastError = null;
      } catch (error) {
        // Skipping a tick is safe; signing a bad price is not reversible.
        lastError = error instanceof Error ? error.message : String(error);
        lastSkippedReasons = error instanceof BasketError ? error.rejected : [];
      }
    }

    if (config.upstreamRelayUrl) {
      try {
        await Promise.allSettled(
          ORACLE_CATALOG.map((entry) => syncUpstreamKey(entry.publicKey)),
        );
        lastUpstreamSyncMs = Date.now();
        await persistRelayCache();
      } catch (error) {
        lastError = error instanceof Error ? error.message : String(error);
      }
    }
  };

  const app = express();
  app.use(cors());
  app.use(express.json({ limit: '128kb' }));

  app.get('/api/v1/health', (_req: Request, res: Response) => {
    res.json({
      ok: true,
      service: 'optn-hedge-oracle',
      mode: config.mode,
      signerPublicKey: signer?.publicKeyHex ?? null,
      signerHalted: signer?.halted ?? null,
      endingTimestamp: config.endingTimestamp,
      upstreamRelayUrl: config.upstreamRelayUrl,
      cachedOracles: relayCache.size,
      lastSignerTickMs,
      lastUpstreamSyncMs,
      lastError,
      lastBasket,
      lastSkippedReasons,
      difficultyReference: difficultyReference
        ? {
            usdPerBch: difficultyReference.usdPerBch,
            mwhPerBch: difficultyReference.mwhPerBch,
            usdPerMwh: difficultyReference.usdPerMwh,
            height: difficultyReference.sample.height ?? null,
          }
        : null,
    });
  });

  app.get('/api/v1/oracles', (_req: Request, res: Response) => {
    const oracles: Array<{
      publicKey: string;
      source: 'optn-signer' | 'mirrored';
      unitCode: string;
      latestMessage: SignedOracleMessageDto | RelayOracleMessage | null;
    }> = [];

    if (signer) {
      oracles.push({
        publicKey: signer.publicKeyHex,
        source: 'optn-signer',
        unitCode: 'USD',
        latestMessage: signer.getLatestPrice(),
      });
    }

    for (const entry of ORACLE_CATALOG) {
      const msgs = relayCache.get(entry.publicKey.toLowerCase()) ?? [];
      oracles.push({
        publicKey: entry.publicKey,
        source: 'mirrored',
        unitCode: entry.unitCode,
        latestMessage: msgs[0] ?? null,
      });
    }

    res.json({
      mode: config.mode,
      signerPublicKey: signer?.publicKeyHex ?? null,
      oracles,
    });
  });

  app.get('/api/v1/prices', (_req: Request, res: Response) => {
    const latestSigner = signer?.getLatestPrice() ?? null;
    res.json({
      signer: latestSigner
        ? {
            publicKey: signer!.publicKeyHex,
            unitCode: 'USD',
            priceValue: latestSigner.priceValue,
            humanPrice:
              latestSigner.priceValue !== undefined
                ? latestSigner.priceValue / config.attestationScaling
                : null,
            messageTimestamp: latestSigner.messageTimestamp,
            messageSequence: latestSigner.messageSequence,
            priceSequence: latestSigner.priceSequence,
          }
        : null,
      mirroredCount: relayCache.size,
    });
  });

  app.get('/api/v1/oracleMessages', (req: Request, res: Response) => {
    const requestedKey = String(req.query.publicKey ?? '').trim().toLowerCase();
    const count = Math.min(
      Math.max(Number.parseInt(String(req.query.count ?? '2'), 10) || 2, 1),
      config.maxHistoryPerOracle,
    );

    if (signer && (!requestedKey || requestedKey === signer.publicKeyHex.toLowerCase())) {
      const msgs = signer.getPriceMessages(count).map((m) => ({
        message: m.message,
        publicKey: m.publicKey,
        signature: m.signature,
      }));
      res.json({ oracleMessages: msgs });
      return;
    }

    if (requestedKey) {
      const mirrored = relayCache.get(requestedKey) ?? [];
      res.json({ oracleMessages: mirrored.slice(0, count) });
      return;
    }

    res.json({ oracleMessages: [] });
  });

  app.get('/api/v1/oracleMetadata', (req: Request, res: Response) => {
    const requestedKey = String(req.query.publicKey ?? '').trim().toLowerCase();
    const count = Math.min(
      Math.max(Number.parseInt(String(req.query.count ?? '20'), 10) || 20, 1),
      50,
    );

    if (signer && (!requestedKey || requestedKey === signer.publicKeyHex.toLowerCase())) {
      const msgs = signer.getMetadataMessages(count).map((m) => ({
        message: m.message,
        publicKey: m.publicKey,
        signature: m.signature,
      }));
      res.json({ oracleMetadata: msgs });
      return;
    }

    res.json({ oracleMetadata: [] });
  });

  const server = http.createServer(app);
  let pollTimer: NodeJS.Timeout | null = null;

  const start = async (): Promise<void> => {
    await checkPublishedSequences();
    await pollOnce();
    pollTimer = setInterval(() => {
      void pollOnce();
    }, config.pollIntervalMs);
    await new Promise<void>((resolve) => {
      server.listen(config.port, config.host, resolve);
    });
  };

  const stop = async (): Promise<void> => {
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
    await new Promise<void>((resolve, reject) => {
      server.close((err) => (err ? reject(err) : resolve()));
    });
  };

  return {
    app,
    server,
    config,
    signer,
    pollOnce,
    start,
    stop,
  };
}

const isEntryPoint =
  process.argv[1] &&
  path.resolve(process.argv[1]) ===
    path.resolve(new URL(import.meta.url).pathname);

if (isEntryPoint) {
  createOptnOracleApp()
    .then(async (ctx) => {
      await ctx.start();
      console.log(
        `OPTN Price Oracle (${ctx.config.mode}) listening on http://${ctx.config.host}:${ctx.config.port}`,
      );
      if (ctx.signer) {
        console.log(`OPTN Oracle Public Key: ${ctx.signer.publicKeyHex}`);
      }
    })
    .catch((err) => {
      console.error('Failed to start OPTN Price Oracle:', err);
      process.exit(1);
    });
}
