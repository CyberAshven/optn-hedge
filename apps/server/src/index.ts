import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import cors from 'cors';
import express, { type Request, type Response } from 'express';
import { WebSocketServer, type WebSocket } from 'ws';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import {
  DEFAULT_ESTIMATED_MINER_FEE_SATS,
  ANYHEDGE_DUST_LIMIT,
  buildOptnHedgeFeeOutputs,
  computeContractEconomyFromCollateral,
  fetchChainlinkPrice,
  generatePayoutCurve,
  buildOptnUsdOracleEntries,
  buildOracleCatalog,
  getLatestSafeMaturityTimestamp,
  isOracleOpenForNewContracts,
  parseSeriesId,
  resolveActiveOptnHedgeRecipients,
  toAnyHedgeContractFees,
  type CreateOfferRequest,
  type FeeConfigSummaryDto,
  type RegisterFundingRequest,
  type SimulationRequest,
  type SimulationResponse,
  type SubmitFundingInputsRequest,
  type SubmitFundingSignatureRequest,
  type MutualCloseKind,
  type SubmitMutualCloseRequest,
  type SeriesOrderStatus,
  type OnchainOfferStatus,
  type PrepareOfferRequest,
  type SubmitOrderRequest,
  type TakeOfferRequest,
  type TakeOnchainOfferRequest,
} from '@optn-hedge/shared';
import { loadServerConfig, resolveBackupDir, type ServerConfig } from './config.js';
import { AnyHedgeService } from './services/anyhedgeService.js';
import {
  ElectrumChainClient,
  createElectrumNetworkProvider,
} from './services/chainClient.js';
import { OracleService } from './services/oracleService.js';
import {
  OrderbookService,
  type OrderbookEvent,
} from './services/orderbookService.js';
import { SettlementWatcher } from './services/settlementWatcher.js';
import { BatchAuctionService } from './services/batchAuctionService.js';
import { FundingSessionService } from './services/fundingSessionService.js';
import { MutualCloseService } from './services/mutualCloseService.js';
import { RustMatchEngine } from './services/matchEngine.js';
import { OnchainOfferService } from './services/onchainOfferService.js';
import { PriceGuard } from './services/priceGuard.js';
import { withoutFeeAddresses } from './services/publicJson.js';
import { StateStore } from './store.js';
import { BackupScheduler } from './services/backupScheduler.js';
import {
  ConnectionLimiter,
  clientIpFromHeaders,
  createRateLimitMiddleware,
} from './services/rateLimiter.js';

export interface OptnHedgeAppContext {
  app: express.Express;
  server: http.Server;
  wss: WebSocketServer;
  config: ServerConfig;
  store: StateStore;
  oracleService: OracleService;
  anyhedgeService: AnyHedgeService;
  orderbookService: OrderbookService;
  settlementWatcher: SettlementWatcher;
  batchAuction: BatchAuctionService | null;
  onchainOffers: OnchainOfferService | null;
  priceGuard: PriceGuard;
  fundingSessions: FundingSessionService | null;
  mutualClose: MutualCloseService | null;
  backups: BackupScheduler | null;
  start: () => Promise<void>;
  stop: () => Promise<void>;
}

export async function createOptnHedgeApp(
  customConfig?: Partial<ServerConfig>,
): Promise<OptnHedgeAppContext> {
  const config: ServerConfig = {
    ...loadServerConfig(),
    ...customConfig,
  };
  if (customConfig?.dataDir !== undefined && customConfig.backupDir === undefined) {
    config.backupDir = resolveBackupDir(process.env.BACKUP_DIR, config.dataDir);
  }

  const expectedFeePrefix = config.bchNetwork === 'chipnet' ? 'bchtest:' : 'bitcoincash:';
  const wrongNetworkFee = resolveActiveOptnHedgeRecipients(config.feeConfig, false).find(
    (recipient) => !recipient.address.toLowerCase().startsWith(expectedFeePrefix),
  );
  if (wrongNetworkFee) {
    throw new Error(
      `Fee recipient ${wrongNetworkFee.id} is not a ${expectedFeePrefix} address but BCH_NETWORK is ${config.bchNetwork}.`,
    );
  }

  const store = new StateStore(config.dataDir);
  await store.init();
  const backups =
    config.backupDir && store.databasePath
      ? new BackupScheduler(store, config.backupDir, config.backupIntervalMs, config.backupKeep)
      : null;

  const clients = new Set<WebSocket>();
  const broadcast = (payload: unknown): void => {
    const raw = JSON.stringify(payload, withoutFeeAddresses);
    for (const ws of clients) {
      if (ws.readyState === 1) {
        ws.send(raw);
      }
    }
  };

  if (config.optnOraclePublicKeys.length > 0 && !config.optnOracleEndingTimestamp) {
    throw new Error('OPTN_ORACLE_PUBLIC_KEYS requires OPTN_ORACLE_ENDING_TIMESTAMP.');
  }
  const oracleCatalog = buildOracleCatalog(
    config.optnOraclePublicKeys.length > 0
      ? buildOptnUsdOracleEntries(
          config.optnOraclePublicKeys,
          config.optnOracleEndingTimestamp as number,
        )
      : [],
  );
  const optnKeys = new Set(config.optnOraclePublicKeys.map((k) => k.toLowerCase()));
  const findOracle = (publicKey: string) =>
    oracleCatalog.find((e) => e.publicKey.toLowerCase() === publicKey.trim().toLowerCase());

  const oracleService = new OracleService(
    {
      primaryUrl: config.primaryOracleRelayUrl,
      backupUrl: config.backupOracleRelayUrl,
      fallbackUrl: config.fallbackOracleRelayUrl,
      catalog: oracleCatalog,
    },
    (ticks) => {
      broadcast({
        type: 'prices',
        ticks,
        oracleStatus: oracleService.getRelayStatus(),
      });
      void batchAuction?.runDueBatches();
      void onchainOffers?.matchOffers();
    },
  );
  const networkProvider = config.electrumServers
    ? createElectrumNetworkProvider(config.bchNetwork, config.electrumServers)
    : null;
  const anyhedgeService = new AnyHedgeService(
    config.feeConfig,
    new AnyHedgeManager(networkProvider ? { networkProvider } : {}),
  );
  const priceGuard = new PriceGuard({
    fetchReference:
      config.chainlinkRpcUrls.length > 0
        ? () => fetchChainlinkPrice({ rpcUrls: config.chainlinkRpcUrls })
        : null,
    maxDeviationBps: config.priceGuardMaxDeviationBps,
  });
  const orderbookService = new OrderbookService({
    store,
    oracleService,
    anyhedgeService,
    feeConfig: config.feeConfig,
    oracleCatalog,
    network: config.bchNetwork,
    priceGuard,
    onEvent: (event: OrderbookEvent) => broadcast(event),
  });
  const chain = networkProvider ? new ElectrumChainClient(networkProvider) : null;
  const engine = config.matchEngineBinary ? new RustMatchEngine(config.matchEngineBinary) : null;
  let batchAuction: BatchAuctionService | null = null;
  let batchAuctionUnavailable = '';
  if (!chain) {
    batchAuctionUnavailable = 'chain access is disabled (ELECTRUM_SERVERS=none)';
  } else if (!engine) {
    batchAuctionUnavailable = 'optn-match binary not found (build it or set OPTN_MATCH_BIN)';
  } else {
    batchAuction = new BatchAuctionService({
      store,
      oracleService,
      anyhedgeService,
      engine,
      chain,
      network: config.bchNetwork,
      oracleCatalog,
      unitCodes: config.seriesUnitCodes,
      priceGuard,
      maxOrderLots: config.maxOrderLots,
      onEvent: (event) => broadcast(event),
    });
  }
  const onchainOffers = chain
    ? new OnchainOfferService({
        store,
        chain,
        oracleService,
        anyhedgeService,
        engine,
        priceGuard,
        feeConfig: config.feeConfig,
        network: config.bchNetwork,
        oracleCatalog,
        unitCodes: config.seriesUnitCodes,
        maxLots: config.maxOrderLots,
        maxPriceMoveBps: config.fundingMaxPriceMoveBps,
        onEvent: (event) => broadcast(event),
      })
    : null;
  if (batchAuctionUnavailable) {
    console.warn(`Batch auction disabled: ${batchAuctionUnavailable}.`);
  }

  const settlementWatcher = new SettlementWatcher({
    store,
    oracleService,
    anyhedgeService,
    chain,
    autoBroadcast: config.settlementAutoBroadcast,
    fundingWatchMs: config.fundingWatchMs,
    onContractUpdated: (contract) =>
      broadcast({ type: 'contract_updated', contract }),
  });

  const fundingSessions = chain
    ? new FundingSessionService({
        store,
        chain,
        oracleService,
        settlementWatcher,
        network: config.bchNetwork,
        inputsWindowMs: config.fundingInputsWindowMs,
        signingWindowMs: config.fundingSigningWindowMs,
        maxPriceMoveBps: config.fundingMaxPriceMoveBps,
        onVoided: async (contract, defaultedSides) => {
          await batchAuction?.handleVoidedContract(contract, defaultedSides);
        },
        onContractUpdated: (contract) => broadcast({ type: 'contract_updated', contract }),
      })
    : null;
  const mutualClose = chain
    ? new MutualCloseService({
        store,
        chain,
        anyhedgeService,
        oracleService,
        settlementWatcher,
        proposalWindowMs: config.mutualCloseWindowMs,
        onContractUpdated: (contract) => broadcast({ type: 'contract_updated', contract }),
      })
    : null;
  let fundingExpiryTimer: NodeJS.Timeout | null = null;
  let onchainOfferTimer: NodeJS.Timeout | null = null;

  const app = express();
  app.set('trust proxy', config.trustProxy);
  app.disable('x-powered-by');
  app.set('json replacer', withoutFeeAddresses);
  app.use((_req: Request, res: Response, next) => {
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('Referrer-Policy', 'no-referrer');
    res.setHeader('X-Frame-Options', 'DENY');
    next();
  });
  const rateLimit = createRateLimitMiddleware(config.rateLimit);
  app.use(rateLimit);
  const rateLimitPruneTimer = setInterval(() => {
    for (const limiter of Object.values(rateLimit.limiters)) limiter?.pruneIdle();
  }, 60_000);
  rateLimitPruneTimer.unref();
  app.use(cors());
  app.use(express.json({ limit: '256kb' }));

  app.get('/api/v1/health', (_req: Request, res: Response) => {
    res.json({
      ok: true,
      service: 'optn-hedge',
      mode: 'p2p-non-custodial',
      lpLiability: false,
      oraclesCached: oracleService.getAllCachedTicks().length,
      oracleStatus: oracleService.getRelayStatus(),
      openOffers: orderbookService.listOpenOffers().length,
      contractsTracked: orderbookService.listContracts().length,
      network: config.bchNetwork,
      chainVerification: settlementWatcher.hasChain,
      batchAuction: batchAuction !== null,
      onchainOffers: onchainOffers !== null,
      priceGuard: priceGuard.status(oracleService.getBchUsdHumanPrice()),
      settlementAutoBroadcast: config.settlementAutoBroadcast,
    });
  });

  app.get('/api/v1/oracles', async (req: Request, res: Response) => {
    if (req.query.refresh === '1' && oracleService.getAllCachedTicks().length === 0) {
      await oracleService.refreshAll();
    }
    const ticks = new Map(
      oracleService.getAllCachedTicks().map((t) => [t.publicKey.toLowerCase(), t]),
    );
    res.json({
      oracleStatus: oracleService.getRelayStatus(),
      oracles: oracleCatalog.map((entry, priority) => ({
        ...entry,
        priority,
        operator: optnKeys.has(entry.publicKey.toLowerCase()) ? 'OPTN Labs' : 'General Protocols',
        latestTick: ticks.get(entry.publicKey.toLowerCase()) ?? null,
        openForNewContracts: isOracleOpenForNewContracts(
          entry,
          Math.floor(Date.now() / 1000),
        ),
        latestSafeMaturityTimestamp: getLatestSafeMaturityTimestamp(entry),
      })),
    });
  });

  app.get('/api/v1/fee-config', (_req: Request, res: Response) => {
    const active = resolveActiveOptnHedgeRecipients(config.feeConfig, false);

    const summary: FeeConfigSummaryDto = {
      bps: config.feeConfig.bps.toString(),
      feeMultiplier: config.feeConfig.feeMultiplier ?? 1,
      maxUsd: config.feeConfig.maxUsd,
      maxSatoshis: config.feeConfig.maxSatoshis.toString(),
      dustLimitSatoshis: ANYHEDGE_DUST_LIMIT.toString(),
      feeEnabled: active.length > 0,
    };
    res.json(summary);
  });

  app.post('/api/v1/simulate', async (req: Request, res: Response) => {
    try {
      const body = req.body as SimulationRequest;
      const entry = findOracle(body.oraclePublicKey);
      if (!entry) {
        res.status(400).json({ error: 'Unsupported oraclePublicKey.' });
        return;
      }

      let startPrice = body.startPriceOverride;
      if (!startPrice) {
        const tick =
          oracleService.getCachedTick(entry.publicKey) ??
          (await oracleService.getOrFetchLatestTick(entry.publicKey));
        startPrice = tick.priceValue;
      }

      const economy = computeContractEconomyFromCollateral({
        startPrice,
        mode: body.mode,
        side: body.side,
        collateralBch: body.collateralBch,
        lowLiquidationPriceMultiplier: body.lowLiquidationPriceMultiplier,
        highLiquidationPriceMultiplier: body.highLiquidationPriceMultiplier,
        minimumNominalUnits: entry.minimumNominalUnits,
        maximumNominalUnits: entry.maximumNominalUnits,
      });

      const feeOutputsRaw = buildOptnHedgeFeeOutputs({
        contractCollateralSatoshis: economy.payoutSats,
        nominalUnits: economy.nominalUnits,
        startPrice: economy.startPrice,
        longInputInSatoshis: economy.longInputInSatoshis,
        durationInSeconds: body.durationInSeconds,
        bchUsdPrice: oracleService.getBchUsdHumanPrice(),
        rotationSeed: `${entry.publicKey}:${economy.nominalUnits}`,
        config: config.feeConfig,
        useEnvOverrides: false,
      });
      const feeInputs = toAnyHedgeContractFees(feeOutputsRaw);
      const devFeeOutputs = feeOutputsRaw.map((o, idx) => ({
        id: `settlement-fee-${idx + 1}`,
        name: feeInputs[idx].name,
        description: feeInputs[idx].description,
        address: o.address,
        satoshis: o.valueSatoshis.toString(),
      }));
      const totalDevFee = feeOutputsRaw.reduce(
        (sum, o) => sum + o.valueSatoshis,
        0n,
      );

      const makerCollateral =
        body.side === 'short'
          ? economy.shortInputInSatoshis
          : economy.longInputInSatoshis;
      const makerPremiumSatoshis =
        (makerCollateral * BigInt(Math.round(body.makerPremiumBps ?? 0))) /
        10_000n;

      const curve = generatePayoutCurve({
        nominalUnitsXSatsPerBch: economy.nominalUnitsXSatsPerBch,
        satsForNominalUnitsAtHighLiquidation:
          economy.satsForNominalUnitsAtHighLiquidation,
        payoutSats: economy.payoutSats,
        lowLiquidationPrice: economy.lowLiquidationPrice,
        highLiquidationPrice: economy.highLiquidationPrice,
        startPrice: economy.startPrice,
        attestationScaling: entry.attestationScaling,
      });

      const response: SimulationResponse = {
        oraclePublicKey: entry.publicKey,
        unitCode: entry.unitCode,
        mode: body.mode,
        side: body.side,
        startPrice: Number(economy.startPrice),
        humanStartPrice: Number(economy.startPrice) / entry.attestationScaling,
        nominalUnits: economy.nominalUnits,
        lowLiquidationPrice: Number(economy.lowLiquidationPrice),
        highLiquidationPrice: Number(economy.highLiquidationPrice),
        humanLowLiquidationPrice:
          Number(economy.lowLiquidationPrice) / entry.attestationScaling,
        humanHighLiquidationPrice:
          Number(economy.highLiquidationPrice) / entry.attestationScaling,
        shortLeverage: economy.shortLeverage,
        longLeverage: economy.longLeverage,
        shortInputSatoshis: economy.shortInputInSatoshis.toString(),
        longInputSatoshis: economy.longInputInSatoshis.toString(),
        totalCollateralSatoshis: economy.payoutSats.toString(),
        estimatedMinerCostSatoshis: DEFAULT_ESTIMATED_MINER_FEE_SATS.toString(),
        makerPremiumSatoshis: makerPremiumSatoshis.toString(),
        totalDevFeeSatoshis: totalDevFee.toString(),
        devFeeOutputs,
        payoutCurve: curve,
      };
      res.json(response);
    } catch (error) {
      res.status(400).json({
        error: error instanceof Error ? error.message : 'Simulation failed.',
      });
    }
  });

  app.get('/api/v1/offers', (req: Request, res: Response) => {
    const offers = orderbookService.listOpenOffers({
      oraclePublicKey:
        typeof req.query.oraclePublicKey === 'string'
          ? req.query.oraclePublicKey
          : undefined,
      takerSide:
        req.query.takerSide === 'short' || req.query.takerSide === 'long'
          ? req.query.takerSide
          : undefined,
      mode: typeof req.query.mode === 'string' ? req.query.mode : undefined,
    });
    res.json({ offers });
  });

  app.post('/api/v1/offers', async (req: Request, res: Response) => {
    try {
      const result = await orderbookService.createOffer(
        req.body as CreateOfferRequest,
      );
      res.status(201).json(result);
    } catch (error) {
      res.status(400).json({
        error:
          error instanceof Error ? error.message : 'Failed to create offer.',
      });
    }
  });

  app.delete('/api/v1/offers/:id', async (req: Request, res: Response) => {
    try {
      const offerId = String(req.params.id ?? '');
      const body = req.body as
        | { cancelToken?: string; signature?: string }
        | undefined;
      const cancelToken =
        (req.headers['x-cancel-token'] as string | undefined) ??
        body?.cancelToken ??
        '';
      const signature =
        (req.headers['x-cancel-signature'] as string | undefined) ??
        body?.signature;
      await orderbookService.cancelOffer(offerId, { cancelToken, signature });
      res.json({ ok: true, offerId });
    } catch (error) {
      res.status(400).json({
        error:
          error instanceof Error ? error.message : 'Failed to cancel offer.',
      });
    }
  });

  app.post('/api/v1/offers/:id/take', async (req: Request, res: Response) => {
    try {
      const offerId = String(req.params.id ?? '');
      const contract = await orderbookService.takeOffer(
        offerId,
        req.body as TakeOfferRequest,
      );
      res.status(201).json({ contract });
    } catch (error) {
      res.status(400).json({
        error: error instanceof Error ? error.message : 'Failed to take offer.',
      });
    }
  });

  app.get('/api/v1/contracts', (_req: Request, res: Response) => {
    res.json({ contracts: orderbookService.listContracts() });
  });

  app.get('/api/v1/contracts/:address', (req: Request, res: Response) => {
    const contract = orderbookService.getContract(String(req.params.address ?? ''));
    if (!contract) {
      res.status(404).json({ error: 'Contract not found.' });
      return;
    }
    res.json({ contract });
  });

  app.post(
    '/api/v1/contracts/:address/funding',
    async (req: Request, res: Response) => {
      try {
        const address = String(req.params.address ?? '');
        const body = (req.body ?? {}) as Partial<RegisterFundingRequest>;
        if (!settlementWatcher.hasChain) {
          // Development only (ELECTRUM_SERVERS=none): funding is taken on trust.
          const contract = await orderbookService.registerFunding(
            address,
            body as RegisterFundingRequest,
          );
          res.json({ contract });
          return;
        }
        const contract = await settlementWatcher.verifyFunding(address, body.fundingTxId);
        if (contract.status === 'awaiting_funding') {
          res.status(409).json({
            error: contract.fundingIssue ?? 'Funding transaction not found on-chain yet.',
            contract,
          });
          return;
        }
        res.json({ contract });
      } catch (error) {
        res.status(400).json({
          error:
            error instanceof Error
              ? error.message
              : 'Failed to register funding.',
        });
      }
    },
  );

  app.post(
    '/api/v1/contracts/:address/check-settlement',
    async (req: Request, res: Response) => {
      try {
        const contract = await settlementWatcher.checkContract(
          String(req.params.address ?? ''),
        );
        res.json({ contract });
      } catch (error) {
        res.status(400).json({
          error:
            error instanceof Error
              ? error.message
              : 'Settlement check failed.',
        });
      }
    },
  );

  const requireSessions = (res: Response): FundingSessionService | null => {
    if (!fundingSessions) {
      res.status(503).json({ error: 'Funding sessions need chain access (ELECTRUM_SERVERS).' });
    }
    return fundingSessions;
  };

  app.post('/api/v1/contracts/:address/funding/inputs', async (req: Request, res: Response) => {
    const sessions = requireSessions(res);
    if (!sessions) return;
    try {
      const contract = await sessions.submitInputs(
        String(req.params.address ?? ''),
        req.body as SubmitFundingInputsRequest,
      );
      res.json({ contract });
    } catch (error) {
      res.status(400).json({ error: error instanceof Error ? error.message : 'Inputs rejected.' });
    }
  });

  app.post('/api/v1/contracts/:address/funding/signature', async (req: Request, res: Response) => {
    const sessions = requireSessions(res);
    if (!sessions) return;
    try {
      const contract = await sessions.submitSignature(
        String(req.params.address ?? ''),
        req.body as SubmitFundingSignatureRequest,
      );
      res.json({ contract });
    } catch (error) {
      res.status(400).json({ error: error instanceof Error ? error.message : 'Signature rejected.' });
    }
  });

  app.post(
    '/api/v1/contracts/:address/settle',
    async (req: Request, res: Response) => {
      try {
        const contract = await settlementWatcher.settle(String(req.params.address ?? ''));
        res.status(contract.status === 'settled' ? 200 : 502).json({ contract });
      } catch (error) {
        res.status(400).json({
          error: error instanceof Error ? error.message : 'Settlement failed.',
        });
      }
    },
  );

  const requireMutualClose = (res: Response): MutualCloseService | null => {
    if (!mutualClose) {
      res.status(503).json({ error: 'Mutual close needs chain access (ELECTRUM_SERVERS).' });
    }
    return mutualClose;
  };

  app.get('/api/v1/contracts/:address/mutual-close/preview', async (req: Request, res: Response) => {
    const service = requireMutualClose(res);
    if (!service) return;
    try {
      const kind = String(req.query.kind ?? 'early_maturation') as MutualCloseKind;
      if (kind !== 'early_maturation' && kind !== 'refund') {
        res.status(400).json({ error: "kind must be 'early_maturation' or 'refund'." });
        return;
      }
      const price = req.query.settlementPrice === undefined ? undefined : String(req.query.settlementPrice);
      res.json({ preview: await service.preview(String(req.params.address ?? ''), kind, price) });
    } catch (error) {
      res.status(400).json({ error: error instanceof Error ? error.message : 'Preview failed.' });
    }
  });

  app.post('/api/v1/contracts/:address/mutual-close', async (req: Request, res: Response) => {
    const service = requireMutualClose(res);
    if (!service) return;
    try {
      const contract = await service.submit(
        String(req.params.address ?? ''),
        (req.body ?? {}) as SubmitMutualCloseRequest,
      );
      res.json({ contract });
    } catch (error) {
      res.status(400).json({ error: error instanceof Error ? error.message : 'Mutual close rejected.' });
    }
  });

  const requireAuction = (res: Response): BatchAuctionService | null => {
    if (!batchAuction) {
      res.status(503).json({ error: `Batch auction unavailable: ${batchAuctionUnavailable}.` });
    }
    return batchAuction;
  };

  app.get('/api/v1/series', (_req: Request, res: Response) => {
    const auction = requireAuction(res);
    if (auction) res.json({ series: auction.listSeries() });
  });

  app.get('/api/v1/series/:id/required-funds', (req: Request, res: Response) => {
    const auction = requireAuction(res);
    if (!auction) return;
    try {
      const spec = parseSeriesId(String(req.params.id ?? ''));
      const oracle = auction.oracleForSeries(spec);
      const tick = oracleService.getCachedTick(oracle.publicKey);
      if (!tick) throw new Error(`No ${spec.unitCode} oracle price yet.`);
      const side = req.query.side === 'long' ? 'long' : 'short';
      const lots = Number.parseInt(String(req.query.lots ?? ''), 10);
      const limit = Number.parseInt(String(req.query.limitPremiumBps ?? '0'), 10) || 0;
      if (!Number.isSafeInteger(lots) || lots < 1) throw new Error('lots must be a positive integer.');
      const satoshis = auction.requiredFundsSatoshis(spec, oracle, side, lots, limit, BigInt(tick.priceValue));
      res.json({ satoshis: satoshis.toString() });
    } catch (error) {
      res.status(400).json({ error: error instanceof Error ? error.message : 'Bad request.' });
    }
  });

  app.post('/api/v1/chain/utxos', async (req: Request, res: Response) => {
    if (!chain) {
      res.status(503).json({ error: 'Chain access is disabled.' });
      return;
    }
    const addresses = (req.body as { addresses?: unknown })?.addresses;
    if (!Array.isArray(addresses) || addresses.length === 0 || addresses.length > 60) {
      res.status(400).json({ error: 'addresses must list 1-60 CashAddresses.' });
      return;
    }
    try {
      const lists = await Promise.all(addresses.map((a) => chain.getUtxos(String(a))));
      res.json({
        utxos: lists.flatMap((list, index) =>
          list
            .filter((u) => !u.hasToken)
            .map((u) => ({
              address: String(addresses[index]),
              txid: u.txid,
              vout: u.vout,
              satoshis: u.satoshis.toString(),
              height: u.height,
            })),
        ),
      });
    } catch (error) {
      res.status(502).json({ error: error instanceof Error ? error.message : 'Chain lookup failed.' });
    }
  });

  app.post('/api/v1/orders', async (req: Request, res: Response) => {
    const auction = requireAuction(res);
    if (!auction) return;
    try {
      const order = await auction.submitOrder(req.body as SubmitOrderRequest);
      res.status(201).json({ order });
    } catch (error) {
      res.status(400).json({ error: error instanceof Error ? error.message : 'Order rejected.' });
    }
  });

  app.get('/api/v1/orders', (req: Request, res: Response) => {
    const auction = requireAuction(res);
    if (!auction) return;
    const status = typeof req.query.status === 'string' ? req.query.status : 'open';
    if (!['open', 'filled', 'cancelled', 'rejected'].includes(status)) {
      res.status(400).json({ error: 'status must be open, filled, cancelled or rejected.' });
      return;
    }
    const limit = Number.parseInt(String(req.query.limit ?? ''), 10);
    res.json({
      orders: auction.listOrders({
        seriesId: typeof req.query.seriesId === 'string' ? req.query.seriesId : undefined,
        status: status as SeriesOrderStatus,
        limit: Number.isFinite(limit) ? limit : undefined,
      }),
    });
  });
  app.get('/api/v1/orders/:id', (req: Request, res: Response) => {
    const auction = requireAuction(res);
    if (!auction) return;
    const order = auction.getOrder(String(req.params.id ?? ''));
    if (!order) {
      res.status(404).json({ error: 'Order not found.' });
      return;
    }
    res.json({ order });
  });

  app.delete('/api/v1/orders/:id', async (req: Request, res: Response) => {
    const auction = requireAuction(res);
    if (!auction) return;
    try {
      const signature = String((req.body as { signature?: unknown } | undefined)?.signature ?? '');
      const order = await auction.cancelOrder(String(req.params.id ?? ''), signature);
      res.json({ order });
    } catch (error) {
      res.status(400).json({ error: error instanceof Error ? error.message : 'Cancel failed.' });
    }
  });

  app.get('/api/v1/batches', (req: Request, res: Response) => {
    const auction = requireAuction(res);
    if (!auction) return;
    const seriesId = typeof req.query.seriesId === 'string' ? req.query.seriesId : undefined;
    const limit = Number.parseInt(String(req.query.limit ?? '20'), 10) || 20;
    res.json({ batches: auction.listBatches(seriesId, limit) });
  });

  const withOffers =
    (work: (offers: OnchainOfferService, req: Request, res: Response) => Promise<void>) =>
    async (req: Request, res: Response): Promise<void> => {
      if (!onchainOffers) {
        res.status(503).json({ error: 'On-chain offers need chain access (ELECTRUM_SERVERS).' });
        return;
      }
      try {
        await work(onchainOffers, req, res);
      } catch (error) {
        res.status(400).json({ error: error instanceof Error ? error.message : 'Request failed.' });
      }
    };

  app.get(
    '/api/v1/onchain-offers',
    withOffers(async (offers, req, res) => {
      const status = typeof req.query.status === 'string' ? req.query.status : 'open';
      if (!['open', 'filled', 'cancelled', 'refunded', 'dropped'].includes(status)) {
        throw new Error('status must be open, filled, cancelled, refunded or dropped.');
      }
      const limit = Number.parseInt(String(req.query.limit ?? ''), 10);
      res.json({
        offers: offers.list({
          seriesId: typeof req.query.seriesId === 'string' ? req.query.seriesId : undefined,
          status: status as OnchainOfferStatus,
          limit: Number.isFinite(limit) ? limit : undefined,
        }),
      });
    }),
  );

  app.get(
    '/api/v1/onchain-offers/:id',
    withOffers(async (offers, req, res) => {
      const offer = offers.get(String(req.params.id ?? ''));
      if (!offer) {
        res.status(404).json({ error: 'Offer not found.' });
        return;
      }
      res.json({ offer });
    }),
  );

  app.post(
    '/api/v1/onchain-offers/prepare',
    withOffers(async (offers, req, res) => {
      res.json({ prepared: await offers.prepareOffer((req.body ?? {}) as PrepareOfferRequest) });
    }),
  );

  app.post(
    '/api/v1/onchain-offers',
    withOffers(async (offers, req, res) => {
      const body = (req.body ?? {}) as { transactionHex?: unknown; txid?: unknown };
      const offer = await offers.submitOffer({
        transactionHex: typeof body.transactionHex === 'string' ? body.transactionHex : undefined,
        txid: typeof body.txid === 'string' ? body.txid : undefined,
      });
      res.status(201).json({ offer });
    }),
  );

  app.post(
    '/api/v1/onchain-offers/:id/take',
    withOffers(async (offers, req, res) => {
      const request = (req.body ?? {}) as TakeOnchainOfferRequest;
      res.json({ prepared: await offers.prepareTake(String(req.params.id ?? ''), request) });
    }),
  );

  app.post(
    '/api/v1/onchain-offers/:id/cancel',
    withOffers(async (offers, req, res) => {
      res.json({ prepared: offers.prepareCancel(String(req.params.id ?? '')) });
    }),
  );

  app.post(
    '/api/v1/onchain-offers/:id/submit',
    withOffers(async (offers, req, res) => {
      const signed = String((req.body as { signedTransactionHex?: unknown } | undefined)?.signedTransactionHex ?? '');
      res.json({ offer: await offers.submitSpend(String(req.params.id ?? ''), signed) });
    }),
  );

  if (fs.existsSync(config.docsArchiveDir)) {
    app.use('/docs/archive', express.static(config.docsArchiveDir));
  }

  if (config.serveWebDist && fs.existsSync(config.webDistDir)) {
    app.use(express.static(config.webDistDir));
    app.get('/{*splat}', (_req: Request, res: Response) => {
      res.sendFile(path.join(config.webDistDir, 'index.html'));
    });
  }

  const server = http.createServer(app);
  // Clients only receive on /ws; anything they send is ignored, so keep frames tiny.
  const wss = new WebSocketServer({ server, path: '/ws', maxPayload: 4096 });
  const wsConnections = new ConnectionLimiter(config.wsMaxPerIp);
  const trustProxyFn = app.get('trust proxy fn') as (address: string, hop: number) => boolean;
  wss.on('connection', (ws, req) => {
    const ip = clientIpFromHeaders(
      req.socket.remoteAddress,
      req.headers['x-forwarded-for'],
      trustProxyFn,
    );
    if (!config.rateLimit.exemptIps.includes(ip) && !wsConnections.tryOpen(ip)) {
      ws.close(1008, 'Too many connections from this address.');
      return;
    }
    const exempt = config.rateLimit.exemptIps.includes(ip);
    ws.on('close', () => {
      if (!exempt) wsConnections.close(ip);
    });
    clients.add(ws);
    ws.send(
      JSON.stringify({
        type: 'hello',
        ticks: oracleService.getAllCachedTicks(),
      }),
    );
    ws.on('close', () => clients.delete(ws));
  });

  const start = async (): Promise<void> => {
    oracleService.startPolling(config.oraclePollMs);
    settlementWatcher.start(config.settlementPollMs);
    if (fundingSessions) {
      fundingExpiryTimer = setInterval(() => {
        void fundingSessions.expireSessions().catch(() => undefined);
      }, 15_000);
    }
    if (onchainOffers) {
      let following = false;
      const followOffers = async (): Promise<void> => {
        // A slow chain server must not pile up rounds; the next one starts after this one ends.
        if (following) return;
        following = true;
        try {
          await onchainOffers.refresh();
          await onchainOffers.refundExpired();
        } finally {
          following = false;
        }
      };
      onchainOfferTimer = setInterval(() => {
        void followOffers().catch((error: unknown) => console.warn('On-chain offer poll failed:', error));
      }, config.onchainOfferPollMs);
    }
    priceGuard.start();
    backups?.start();
    await new Promise<void>((resolve) => {
      server.listen(config.port, config.host, resolve);
    });
  };

  const stop = async (): Promise<void> => {
    oracleService.stopPolling();
    settlementWatcher.stop();
    if (fundingExpiryTimer) clearInterval(fundingExpiryTimer);
    if (onchainOfferTimer) clearInterval(onchainOfferTimer);
    priceGuard.stop();
    clearInterval(rateLimitPruneTimer);
    for (const ws of clients) {
      ws.close();
    }
    await new Promise<void>((resolve, reject) => {
      server.close((err) => (err ? reject(err) : resolve()));
    });
    await backups?.stop();
    store.close();
  };

  return {
    app,
    server,
    wss,
    config,
    store,
    oracleService,
    anyhedgeService,
    orderbookService,
    settlementWatcher,
    batchAuction,
    onchainOffers,
    priceGuard,
    fundingSessions,
    mutualClose,
    backups,
    start,
    stop,
  };
}

const isEntryPoint =
  process.argv[1] &&
  path.resolve(process.argv[1]) ===
    path.resolve(new URL(import.meta.url).pathname);

if (isEntryPoint) {
  createOptnHedgeApp()
    .then(async (ctx) => {
      await ctx.start();
      console.log(
        `OPTN Hedge server listening on http://${ctx.config.host}:${ctx.config.port}`,
      );
      let stopping = false;
      const shutdown = (signal: string) => {
        if (stopping) return;
        stopping = true;
        console.log(`${signal} received, shutting down.`);
        ctx
          .stop()
          .then(() => process.exit(0))
          .catch((err) => {
            console.error('Shutdown failed:', err);
            process.exit(1);
          });
      };
      process.on('SIGTERM', () => shutdown('SIGTERM'));
      process.on('SIGINT', () => shutdown('SIGINT'));
    })
    .catch((err) => {
      console.error('Failed to start OPTN Hedge server:', err);
      process.exit(1);
    });
}
