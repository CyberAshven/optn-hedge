import {
  ANYHEDGE_DUST_LIMIT,
  SATS_PER_BCH,
  cancelSigningDigest,
  estimateSettlementFeeSatoshis,
  getLatestSafeMaturityTimestamp,
  lotsToNominalUnits,
  orderSigningDigest,
  parseSeriesId,
  premiumSatoshis,
  type BatchRecord,
  type ContractSide,
  type EngineBatchInput,
  type EngineBatchResult,
  type EngineOrder,
  type MatchedContract,
  type OracleCatalogEntry,
  type SeriesBookLevel,
  type SeriesOrder,
  type SeriesOrderStatus,
  type SeriesSpec,
  type SeriesSummaryDto,
  type SubmitOrderRequest,
} from '@optn-hedge/shared';
import type { SeriesAuctionState, StateStore } from '../store.js';
import type { AnyHedgeService } from './anyhedgeService.js';
import type { BchNetwork, ChainClient } from './chainClient.js';
import { resolveFundingInputs } from './fundingCoordinator.js';
import type { MatchEngine } from './matchEngine.js';
import type { OracleService } from './oracleService.js';
import type { PriceGuard } from './priceGuard.js';
import { p2pkhAddress, p2pkhLockingBytecodeHex } from './p2pkh.js';
import { authorize } from './proofs.js';

export const MAX_ORDER_LOTS = 100_000;
export const MAX_FUNDING_OUTPOINTS = 20;
/** Keys with at least this many funding defaults, and more defaults than completed fundings, are refused. */
export const MAX_FUNDING_DEFAULTS = 3;
/** Most orders one book request returns. */
export const MAX_LISTED_ORDERS = 2_000;
/**
 * Oldest oracle price a batch may clear at. After an outage the auction goes on
 * at the current price: nobody should sign a contract that starts at an old one.
 */
export const MAX_CLEARING_PRICE_AGE_SECONDS = 300;
/** Most oracle messages one run walks through; far more than the age limit spans. */
const MAX_WINDOWS_PER_RUN = 50;
/** Collateral headroom for price moves between order time and the clearing tick. */
const COLLATERAL_HEADROOM_BPS = 500n;
const FUNDING_MINER_MARGIN_SATS = 3_000n;

export type BatchAuctionEvent =
  | { type: 'order_updated'; order: SeriesOrder }
  | { type: 'batch_cleared'; batch: BatchRecord }
  | { type: 'contract_created'; contract: MatchedContract };

export interface BatchAuctionOptions {
  store: StateStore;
  oracleService: OracleService;
  anyhedgeService: AnyHedgeService;
  engine: MatchEngine;
  chain: ChainClient;
  network: BchNetwork;
  oracleCatalog: ReadonlyArray<OracleCatalogEntry>;
  /** Oracle currencies that get series (default USD only, per the plan). */
  unitCodes?: ReadonlyArray<string>;
  /** Independent start-price check; a price it rejects clears no batch. */
  priceGuard?: PriceGuard;
  /** Largest order accepted (default MAX_ORDER_LOTS). */
  maxOrderLots?: number;
  onEvent?: (event: BatchAuctionEvent) => void;
  now?: () => number;
}

const ORDER_ID_PATTERN = /^[A-Za-z0-9._:-]{1,128}$/;
const OUTPOINT_PATTERN = /^([0-9a-f]{64}):(0|[1-9][0-9]{0,9})$/;

/** Short and long collateral for `nominalUnits` of a series shape at `startPrice`. */
export function seriesCollateral(
  spec: SeriesSpec,
  nominalUnits: number,
  startPrice: bigint,
): { short: bigint; long: bigint } {
  const scaled = BigInt(nominalUnits) * SATS_PER_BCH;
  const low = BigInt(Math.round(spec.shape.lowLiquidationPriceMultiplier * Number(startPrice)));
  const high = BigInt(Math.round(spec.shape.highLiquidationPriceMultiplier * Number(startPrice)));
  const atStart = scaled / startPrice;
  const atHigh = spec.shape.mode === 'hedge' ? 0n : scaled / high;
  return { short: atStart - atHigh, long: scaled / low - atStart };
}

export class BatchAuctionService {
  private readonly store: StateStore;
  private readonly oracleService: OracleService;
  private readonly anyhedgeService: AnyHedgeService;
  private readonly engine: MatchEngine;
  private readonly chain: ChainClient;
  private readonly network: BchNetwork;
  private readonly oracleCatalog: ReadonlyArray<OracleCatalogEntry>;
  private readonly unitCodes: ReadonlyArray<string>;
  private readonly priceGuard?: PriceGuard;
  private readonly maxOrderLots: number;
  private readonly onEvent?: (event: BatchAuctionEvent) => void;
  private readonly now: () => number;
  private readonly running = new Set<string>();

  constructor(options: BatchAuctionOptions) {
    this.store = options.store;
    this.oracleService = options.oracleService;
    this.anyhedgeService = options.anyhedgeService;
    this.engine = options.engine;
    this.chain = options.chain;
    this.network = options.network;
    this.oracleCatalog = options.oracleCatalog;
    this.unitCodes = options.unitCodes ?? ['USD'];
    this.priceGuard = options.priceGuard;
    this.maxOrderLots = Math.min(options.maxOrderLots ?? MAX_ORDER_LOTS, MAX_ORDER_LOTS);
    this.onEvent = options.onEvent;
    this.now = options.now ?? Date.now;
  }

  private get addressPrefix(): 'bitcoincash' | 'bchtest' {
    return this.network === 'chipnet' ? 'bchtest' : 'bitcoincash';
  }

  /** The oracle a series settles against: the first catalog entry for its currency. */
  oracleForSeries(spec: SeriesSpec): OracleCatalogEntry {
    if (!this.unitCodes.includes(spec.unitCode)) {
      throw new Error(`Series currency ${spec.unitCode} is not listed.`);
    }
    const entry = this.oracleCatalog.find((e) => e.unitCode === spec.unitCode);
    if (!entry) throw new Error(`No oracle for ${spec.unitCode}.`);
    return entry;
  }

  listSeries(): SeriesSummaryDto[] {
    const out: SeriesSummaryDto[] = [];
    const open = this.store.getOrders().filter((o) => o.status === 'open');
    for (const unit of this.unitCodes) {
      for (const product of ['HEDGE', 'LONG_2X', 'LONG_4X', 'SHORT_2X']) {
        for (const tenor of ['1D', '7D', '30D', '90D']) {
          const spec = parseSeriesId(`${unit}-${product}-${tenor}`);
          let oracle: OracleCatalogEntry;
          try {
            oracle = this.oracleForSeries(spec);
          } catch {
            continue;
          }
          const inSeries = open.filter((o) => o.seriesId === spec.id);
          const state = this.store.getSeriesState(spec.id);
          out.push({
            id: spec.id,
            unitCode: spec.unitCode,
            product: spec.product,
            tenor: spec.tenor,
            oraclePublicKey: oracle.publicKey,
            lotCurrencyUnits: 10,
            shortLevels: levels(inSeries.filter((o) => o.side === 'short'), 'desc'),
            longLevels: levels(inSeries.filter((o) => o.side === 'long'), 'asc'),
            lastClearingPremiumBps: state?.previousClearingPremiumBps ?? null,
            lastClearedAtMs: state?.lastClearedAtMs ?? null,
          });
        }
      }
    }
    return out;
  }

  getOrder(id: string): SeriesOrder | undefined {
    return this.store.getOrder(id);
  }

  /**
   * The public order book: full signed orders (signature and funding outpoints
   * included) so anyone can verify them, show them in their own frontend, or
   * re-run a batch. Sorted by arrival sequence (time priority).
   */
  listOrders(filter: { seriesId?: string; status?: SeriesOrderStatus; limit?: number } = {}): SeriesOrder[] {
    const status = filter.status ?? 'open';
    const limit = Math.max(1, Math.min(filter.limit ?? MAX_LISTED_ORDERS, MAX_LISTED_ORDERS));
    return this.store
      .getOrders()
      .filter((o) => o.status === status && (!filter.seriesId || o.seriesId === filter.seriesId))
      .sort((a, b) => a.seq - b.seq)
      .slice(0, limit);
  }

  listBatches(seriesId?: string, limit = 20): BatchRecord[] {
    const all = this.store.getBatches().filter((b) => !seriesId || b.seriesId === seriesId);
    return all.slice(-Math.max(1, Math.min(limit, 200))).reverse();
  }

  private reservedOutpoints(): Set<string> {
    const reserved = new Set<string>();
    for (const order of this.store.getOrders()) {
      if (order.status === 'open') {
        for (const outpoint of order.fundingOutpoints) reserved.add(outpoint);
      }
    }
    return reserved;
  }

  /** Funds a side must be able to put in for `lots`, with headroom for price moves. */
  requiredFundsSatoshis(
    spec: SeriesSpec,
    oracle: OracleCatalogEntry,
    side: 'short' | 'long',
    lots: number,
    limitPremiumBps: number,
    startPrice: bigint,
  ): bigint {
    const nominalUnits = lotsToNominalUnits(lots, oracle.attestationScaling);
    const collateral = seriesCollateral(spec, nominalUnits, startPrice);
    const own = side === 'short' ? collateral.short : collateral.long;
    const withHeadroom = own + (own * COLLATERAL_HEADROOM_BPS) / 10_000n;
    const nominalXSats = BigInt(nominalUnits) * SATS_PER_BCH;
    const paysPremium =
      (side === 'short' && limitPremiumBps > 0) || (side === 'long' && limitPremiumBps < 0);
    const premium = paysPremium
      ? premiumSatoshis(nominalXSats, startPrice, Math.abs(limitPremiumBps))
      : 0n;
    const sideCosts =
      side === 'short'
        ? estimateSettlementFeeSatoshis({
            nominalUnits,
            startPrice,
            longInputInSatoshis: collateral.long,
            durationInSeconds: spec.durationInSeconds,
          })
        : ANYHEDGE_DUST_LIMIT + 2_000n;
    return withHeadroom + premium + sideCosts + FUNDING_MINER_MARGIN_SATS;
  }

  async submitOrder(req: SubmitOrderRequest): Promise<SeriesOrder> {
    if (typeof req.id !== 'string' || !ORDER_ID_PATTERN.test(req.id)) {
      throw new Error('Order id must be 1-128 characters of [A-Za-z0-9._:-].');
    }
    if (this.store.getOrder(req.id)) throw new Error(`Order id ${req.id} already exists.`);
    const spec = parseSeriesId(String(req.seriesId));
    const oracle = this.oracleForSeries(spec);
    if (req.side !== 'short' && req.side !== 'long') throw new Error('side must be short or long.');
    if (!Number.isSafeInteger(req.lots) || req.lots < 1 || req.lots > this.maxOrderLots) {
      throw new Error(`lots must be an integer from 1 to ${this.maxOrderLots}.`);
    }
    const nominalUnits = lotsToNominalUnits(req.lots, oracle.attestationScaling);
    if (nominalUnits < oracle.minimumNominalUnits || nominalUnits > oracle.maximumNominalUnits) {
      throw new Error(
        `${req.lots} lots is ${nominalUnits} oracle units; allowed ${oracle.minimumNominalUnits}-${oracle.maximumNominalUnits}.`,
      );
    }
    if (!Number.isSafeInteger(req.limitPremiumBps) || Math.abs(req.limitPremiumBps) > 10_000) {
      throw new Error('limitPremiumBps must be an integer between -10000 and 10000.');
    }
    const traderPubkey = String(req.traderPubkey);
    if (!/^(02|03)[0-9a-f]{64}$/.test(traderPubkey)) {
      throw new Error('traderPubkey must be a lowercase 33-byte compressed public key.');
    }
    if (
      !Array.isArray(req.fundingOutpoints) ||
      req.fundingOutpoints.length === 0 ||
      req.fundingOutpoints.length > MAX_FUNDING_OUTPOINTS
    ) {
      throw new Error(`fundingOutpoints must list 1-${MAX_FUNDING_OUTPOINTS} "txid:vout" entries.`);
    }
    const outpoints = req.fundingOutpoints.map((o) => String(o));
    for (const outpoint of outpoints) {
      if (!OUTPOINT_PATTERN.test(outpoint)) {
        throw new Error(`Funding outpoint "${outpoint}" must be lowercase "txid:vout".`);
      }
    }

    const terms = {
      id: req.id,
      seriesId: spec.id,
      side: req.side,
      lots: req.lots,
      limitPremiumBps: req.limitPremiumBps,
      traderPubkey,
      fundingOutpoints: outpoints,
    };
    const auth = await authorize({
      digest: orderSigningDigest(terms),
      publicKeyHex: traderPubkey,
      signature: String(req.signature),
      chain: this.chain,
      addressPrefix: this.addressPrefix,
    });
    if (!auth.ok) throw new Error(`Order signature does not verify for traderPubkey: ${auth.reason}.`);
    // A proof tx signs every funding coin, so coins may sit on any of the
    // wallet's keys; a plain signature only proves traderPubkey.
    if (auth.kind === 'proof' && auth.outpoints.join(',') !== outpoints.join(',')) {
      throw new Error('The proof transaction must spend exactly the order fundingOutpoints, in order.');
    }
    const reputation = this.store.getReputation(traderPubkey);
    if (
      reputation.fundingDefaults >= MAX_FUNDING_DEFAULTS &&
      reputation.fundingDefaults > reputation.fundingsCompleted
    ) {
      throw new Error('This key is suspended after repeated funding defaults.');
    }

    const tick = this.oracleService.getCachedTick(oracle.publicKey);
    if (!tick) throw new Error(`No ${spec.unitCode} oracle price available yet.`);
    const nowSeconds = Math.floor(this.now() / 1000);
    if (nowSeconds + spec.durationInSeconds + 3_600 > getLatestSafeMaturityTimestamp(oracle)) {
      throw new Error(`${spec.id} would mature after the ${spec.unitCode} oracle's safe end date.`);
    }

    const reserved = this.reservedOutpoints();
    const taken = outpoints.find((o) => reserved.has(o));
    if (taken) throw new Error(`Funding outpoint ${taken} is already reserved by an open order.`);

    const inputs = await resolveFundingInputs(
      this.chain,
      outpoints.map((o) => {
        const [txid, vout] = o.split(':');
        return { txid, vout: Number(vout) };
      }),
      this.addressPrefix,
    );
    const ownLock = p2pkhLockingBytecodeHex(traderPubkey);
    const foreign = inputs.find((input) => input.lockingBytecodeHex !== ownLock);
    if (auth.kind === 'signature' && foreign) {
      throw new Error(
        `Funding outpoint ${foreign.txid}:${foreign.vout} is not locked to traderPubkey's P2PKH address.`,
      );
    }
    const available = inputs.reduce((sum, input) => sum + input.satoshis, 0n);
    const required = this.requiredFundsSatoshis(
      spec,
      oracle,
      req.side,
      req.lots,
      req.limitPremiumBps,
      BigInt(tick.priceValue),
    );
    if (available < required) {
      throw new Error(
        `Funding outpoints hold ${available} sats; ${required} sats are needed for ${req.lots} lots.`,
      );
    }

    const order: SeriesOrder = {
      ...terms,
      signature: String(req.signature),
      receivedAtMs: this.now(),
      seq: this.store.takeOrderSeq(),
      status: 'open',
      remainingLots: req.lots,
      filledLots: 0,
      contractAddresses: [],
    };
    if (!this.store.getSeriesState(spec.id)) {
      await this.store.saveSeriesState({
        seriesId: spec.id,
        oraclePublicKey: oracle.publicKey,
        openOracleSequence: tick.priceSequence,
        previousClearingPremiumBps: null,
        lastClearedAtMs: null,
      });
    }
    await this.store.saveOrders([order]);
    this.onEvent?.({ type: 'order_updated', order });
    return order;
  }

  /** Cancels win: an open order is removed before any later batch runs. */
  async cancelOrder(orderId: string, signature: string): Promise<SeriesOrder> {
    const order = this.store.getOrder(orderId);
    if (!order) throw new Error(`Order not found: ${orderId}`);
    const auth = await authorize({
      digest: cancelSigningDigest(orderId),
      publicKeyHex: order.traderPubkey,
      signature,
      chain: this.chain,
      addressPrefix: this.addressPrefix,
    });
    if (!auth.ok) throw new Error(`Cancel signature does not verify for the order trader: ${auth.reason}.`);
    if (order.status !== 'open') return order;
    if (this.running.has(order.seriesId)) {
      throw new Error('A batch for this series is clearing; retry in a moment.');
    }
    const cancelled: SeriesOrder = { ...order, status: 'cancelled' };
    await this.store.saveOrders([cancelled]);
    this.onEvent?.({ type: 'order_updated', order: cancelled });
    return cancelled;
  }

  /**
   * A batch contract was never funded: the honest side's lots go back on the
   * book (same seq, so time priority is kept); a defaulting side's order is
   * cancelled.
   */
  async handleVoidedContract(contract: MatchedContract, defaultedSides: ContractSide[]): Promise<void> {
    if (!contract.seriesId || !contract.shortOrderId || !contract.longOrderId) return;
    const spec = parseSeriesId(contract.seriesId);
    const oracle = this.oracleForSeries(spec);
    const lots = contract.nominalUnits / lotsToNominalUnits(1, oracle.attestationScaling);
    const updated: SeriesOrder[] = [];
    for (const side of ['short', 'long'] as const) {
      const order = this.store.getOrder(side === 'short' ? contract.shortOrderId : contract.longOrderId);
      if (!order) continue;
      const contractAddresses = order.contractAddresses.filter((a) => a !== contract.contractAddress);
      if (defaultedSides.includes(side)) {
        updated.push({
          ...order,
          contractAddresses,
          status: order.status === 'open' || order.status === 'filled' ? 'cancelled' : order.status,
          rejectReason: 'fundingDefault',
        });
      } else if (order.status === 'open' || order.status === 'filled') {
        updated.push({
          ...order,
          contractAddresses,
          status: 'open',
          remainingLots: order.remainingLots + lots,
          filledLots: Math.max(0, order.filledLots - lots),
        });
      }
    }
    await this.store.saveOrders(updated);
    for (const order of updated) this.onEvent?.({ type: 'order_updated', order });
  }

  /** Runs every series whose oracle has published the next price message. */
  async runDueBatches(): Promise<BatchRecord[]> {
    const cleared: BatchRecord[] = [];
    for (const state of this.store.getSeriesStates()) {
      try {
        const batch = await this.runBatch(state.seriesId);
        if (batch) cleared.push(batch);
      } catch (error) {
        console.warn(
          `Batch for ${state.seriesId} failed:`,
          error instanceof Error ? error.message : error,
        );
      }
    }
    return cleared;
  }

  /**
   * Clears the next batch of a series: the first oracle message after the
   * window's opening tick at which orders cross. Returns the batch transcript,
   * or null when nothing crossed.
   */
  async runBatch(seriesId: string): Promise<BatchRecord | null> {
    if (this.running.has(seriesId)) return null;
    this.running.add(seriesId);
    try {
      return await this.clear(seriesId);
    } finally {
      this.running.delete(seriesId);
    }
  }

  private priceAccepted(seriesId: string, oracle: OracleCatalogEntry, priceValue: number): boolean {
    const verdict = this.priceGuard?.check(oracle.unitCode, priceValue / oracle.attestationScaling);
    if (!verdict || verdict.ok) return true;
    console.warn(`${seriesId} not cleared: ${verdict.reason}.`);
    return false;
  }

  private async clear(seriesId: string): Promise<BatchRecord | null> {
    const state = this.store.getSeriesState(seriesId);
    if (!state) return null;
    const spec = parseSeriesId(seriesId);
    const oracle = this.oracleForSeries(spec);
    if (oracle.publicKey !== state.oraclePublicKey) {
      throw new Error(`${seriesId} oracle changed; existing orders must be cancelled first.`);
    }

    const open = this.store
      .getOrders()
      .filter((o) => o.seriesId === seriesId && o.status === 'open');
    const latest = this.oracleService.getCachedTick(oracle.publicKey);
    if (open.length === 0) {
      if (latest && latest.priceSequence > state.openOracleSequence) {
        await this.store.saveSeriesState({ ...state, openOracleSequence: latest.priceSequence });
      }
      return null;
    }

    // Walk forward one oracle message at a time. A window in which nothing
    // crosses leaves no record: its orders carry over with their seq, so the
    // auction catches up in one run after an outage.
    let openSequence = Math.max(
      state.openOracleSequence,
      (latest?.priceSequence ?? 0) - MAX_WINDOWS_PER_RUN,
    );
    const messages = await this.oracleService.getPriceMessagesFrom(
      oracle.publicKey,
      openSequence + 1,
      MAX_WINDOWS_PER_RUN,
    );
    const oldestTimestamp = Math.floor(this.now() / 1000) - MAX_CLEARING_PRICE_AGE_SECONDS;
    let cleared: {
      clearing: (typeof messages)[number];
      inWindow: SeriesOrder[];
      input: EngineBatchInput;
      result: EngineBatchResult;
    } | null = null;
    for (const message of messages) {
      const inWindow = open.filter((o) => o.receivedAtMs < message.messageTimestamp * 1000);
      if (
        message.messageTimestamp >= oldestTimestamp &&
        inWindow.some((o) => o.side === 'short') &&
        inWindow.some((o) => o.side === 'long') &&
        this.priceAccepted(seriesId, oracle, message.priceValue)
      ) {
        const input: EngineBatchInput = {
          seriesId,
          openOracleSequence: openSequence,
          clearingOracleSequence: message.priceSequence,
          clearingOracleTimestamp: message.messageTimestamp,
          clearingOracleMessageHex: message.messageHex,
          previousClearingPremiumBps: state.previousClearingPremiumBps,
          orders: inWindow.map((o) => toEngineOrder(o)),
          cancels: [],
        };
        const result = await this.engine.clear(input);
        if (result.fills.length > 0 || result.rejected.length > 0) {
          cleared = { clearing: message, inWindow, input, result };
          break;
        }
      }
      openSequence = message.priceSequence;
    }
    if (!cleared) {
      if (openSequence !== state.openOracleSequence) {
        await this.store.saveSeriesState({ ...state, openOracleSequence: openSequence });
      }
      return null;
    }
    const { clearing, inWindow, input, result } = cleared;
    const nextState: SeriesAuctionState = {
      ...state,
      openOracleSequence: clearing.priceSequence,
    };
    const batchId = `${seriesId}:${clearing.priceSequence}`;

    const byId = new Map(inWindow.map((o) => [o.id, { ...o }]));
    for (const rejection of result.rejected) {
      const order = byId.get(rejection.orderId);
      if (order) {
        order.status = 'rejected';
        order.rejectReason = rejection.reason;
      }
    }

    const contracts: MatchedContract[] = [];
    const failedFills: Array<{ index: number; error: string }> = [];
    const returnedLots = new Map<string, number>();
    const startPrice = BigInt(clearing.priceValue);
    for (const [index, fill] of result.fills.entries()) {
      const nominalUnits = lotsToNominalUnits(fill.lots, oracle.attestationScaling);
      const nominalXSats = BigInt(nominalUnits) * SATS_PER_BCH;
      let compiled: MatchedContract;
      try {
        compiled = await this.anyhedgeService.compileP2PContract({
          offerId: `${batchId}:${index}`,
          oraclePublicKey: oracle.publicKey,
          unitCode: oracle.unitCode,
          mode: spec.shape.mode,
          makerSide: 'long',
          takerSide: 'short',
          shortPayoutAddress: p2pkhAddress(fill.shortTraderPubkey, this.network),
          longPayoutAddress: p2pkhAddress(fill.longTraderPubkey, this.network),
          shortMutualRedeemPublicKey: fill.shortTraderPubkey,
          longMutualRedeemPublicKey: fill.longTraderPubkey,
          enableMutualRedemption: true,
          nominalUnits,
          startingOracleMessage: clearing.messageHex,
          startingOracleSignature: clearing.signatureHex,
          startPrice: clearing.priceValue,
          attestationScaling: oracle.attestationScaling,
          maturityTimestamp: BigInt(clearing.messageTimestamp + spec.durationInSeconds),
          lowLiquidationPriceMultiplier: spec.shape.lowLiquidationPriceMultiplier,
          highLiquidationPriceMultiplier: spec.shape.highLiquidationPriceMultiplier,
          makerPremiumBps: fill.premiumBps,
          premiumSatoshisOverride: premiumSatoshis(nominalXSats, startPrice, fill.premiumBps),
          bchUsdPrice: this.oracleService.getBchUsdHumanPrice(),
        });
      } catch (error) {
        // The fill's lots go back to both orders; the rest of the batch stands.
        failedFills.push({ index, error: error instanceof Error ? error.message : String(error) });
        for (const id of [fill.shortOrderId, fill.longOrderId]) {
          returnedLots.set(id, (returnedLots.get(id) ?? 0) + fill.lots);
        }
        continue;
      }
      const contract: MatchedContract = {
        ...compiled,
        createdAt: this.now(),
        batchId,
        seriesId,
        shortOrderId: fill.shortOrderId,
        longOrderId: fill.longOrderId,
        premiumBps: fill.premiumBps,
      };
      contracts.push(contract);
      for (const id of [fill.shortOrderId, fill.longOrderId]) {
        const order = byId.get(id);
        if (order) {
          order.filledLots += fill.lots;
          order.contractAddresses = [...order.contractAddresses, contract.contractAddress];
        }
      }
    }

    const remaining = new Map(result.remaining.map((r) => [r.orderId, r.lots]));
    for (const order of byId.values()) {
      if (order.status !== 'open') continue;
      order.remainingLots = (remaining.get(order.id) ?? 0) + (returnedLots.get(order.id) ?? 0);
      if (order.remainingLots === 0) order.status = 'filled';
    }

    const batch: BatchRecord = {
      id: batchId,
      seriesId,
      oraclePublicKey: oracle.publicKey,
      clearingOracleSignatureHex: clearing.signatureHex,
      input,
      result,
      contractAddresses: contracts.map((c) => c.contractAddress),
      failedFills,
      clearedAtMs: this.now(),
    };
    await this.store.commitBatch({
      batch,
      orders: Array.from(byId.values()),
      contracts,
      seriesState: {
        ...nextState,
        previousClearingPremiumBps: result.clearingPremiumBps ?? state.previousClearingPremiumBps,
        lastClearedAtMs: this.now(),
      },
    });

    this.onEvent?.({ type: 'batch_cleared', batch });
    for (const contract of contracts) this.onEvent?.({ type: 'contract_created', contract });
    for (const order of byId.values()) this.onEvent?.({ type: 'order_updated', order });
    return batch;
  }
}

function toEngineOrder(order: SeriesOrder): EngineOrder {
  return {
    id: order.id,
    seriesId: order.seriesId,
    side: order.side,
    lots: order.remainingLots,
    limitPremiumBps: order.limitPremiumBps,
    traderPubkey: order.traderPubkey,
    receivedAtMs: order.receivedAtMs,
    seq: order.seq,
    fundingOutpoints: order.fundingOutpoints,
    signature: order.signature,
  };
}

function levels(orders: ReadonlyArray<SeriesOrder>, direction: 'asc' | 'desc'): SeriesBookLevel[] {
  const byPremium = new Map<number, number>();
  for (const order of orders) {
    byPremium.set(order.limitPremiumBps, (byPremium.get(order.limitPremiumBps) ?? 0) + order.remainingLots);
  }
  return Array.from(byPremium, ([premiumBps, lots]) => ({ premiumBps, lots })).sort((a, b) =>
    direction === 'asc' ? a.premiumBps - b.premiumBps : b.premiumBps - a.premiumBps,
  );
}
