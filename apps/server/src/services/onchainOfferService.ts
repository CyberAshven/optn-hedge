import {
  binToHex,
  decodeTransaction,
  encodeTransaction,
  hash160,
  hashTransaction,
  hexToBin,
  stringify,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import {
  OFFER_CANCEL_ABI,
  OFFER_CONTRACT_NAME,
  addressToLocking,
  buildFillTransaction,
  buildOfferCancelTransaction,
  buildOfferFundingTransaction,
  buildOfferRefundTransaction,
  buildOfferTerms,
  buildOptnHedgeFeeOutputs,
  calculateOptnHedgeFeeTotalSatoshis,
  decodeOfferAnnouncement,
  decodeOfferSpend,
  fillRejection,
  getLatestSafeMaturityTimestamp,
  hedgeAmounts,
  lockingBytecodeToAddress,
  maxOfferWindowSeconds,
  offerFeeAllowance,
  offerFeeBpsForShape,
  offerLockingBytecode,
  offerShapeForSeries,
  parseSeriesId,
  parseStartMessage,
  p2sh32LockingBytecode,
  requiredOfferSatoshis,
  resolveActiveOptnHedgeRecipients,
  seriesIdForShape,
  type ContractSide,
  type EngineBatchResult,
  type EngineOrder,
  type FillLeg,
  type MatchedContract,
  type OfferShape,
  type OfferSpend,
  type OfferTerms,
  type OnchainOffer,
  type OnchainOfferStatus,
  type OptnHedgeFeeConfig,
  type OracleCatalogEntry,
  type OraclePriceTick,
  type PreparedOffer,
  type PreparedOfferSpend,
  type PrepareOfferRequest,
  type StartMessage,
  type TakeOnchainOfferRequest,
} from '@optn-hedge/shared';
import type { StateStore, StoredOnchainOffer } from '../store.js';
import type { AnyHedgeService } from './anyhedgeService.js';
import { verifyTransaction } from './bchVm.js';
import type { BchNetwork, ChainClient } from './chainClient.js';
import { resolveFundingInputs } from './fundingCoordinator.js';
import { verifyFundingTransaction } from './fundingVerifier.js';
import type { MatchEngine } from './matchEngine.js';
import type { OracleService } from './oracleService.js';
import { MAX_START_TICK_AGE_PERIODS } from './orderbookService.js';
import type { PriceGuard } from './priceGuard.js';

const MAX_FUNDING_OUTPOINTS = 20;
const MAX_SPEND_INPUTS = 30;
const DEFAULT_PRICE_RANGE_BPS = 300;
const DEFAULT_VALID_SECONDS = 86_400;
/** A spend or funding transaction unknown to the chain for this long is treated as gone. */
const DROPPED_AFTER_MS = 10 * 60_000;
const MAX_LENIENT_ROUNDS = 10;
export const MAX_LISTED_ONCHAIN_OFFERS = 2_000;

const OUTPOINT_PATTERN = /^([0-9a-f]{64}):(0|[1-9][0-9]{0,9})$/;
const TXID_PATTERN = /^[0-9a-f]{64}$/;

export type OnchainOfferEvent =
  | { type: 'onchain_offer_updated'; offer: OnchainOffer }
  | { type: 'contract_created'; contract: MatchedContract };

export interface OnchainOfferServiceOptions {
  store: StateStore;
  chain: ChainClient;
  oracleService: OracleService;
  anyhedgeService: AnyHedgeService;
  /** Clears crossing offers; without it offers can still be posted, taken and refunded. */
  engine: MatchEngine | null;
  priceGuard: PriceGuard;
  feeConfig: OptnHedgeFeeConfig;
  network: BchNetwork;
  oracleCatalog: ReadonlyArray<OracleCatalogEntry>;
  unitCodes: ReadonlyArray<string>;
  maxLots: number;
  /** A take whose start price moved further than this from the latest price is not relayed. */
  maxPriceMoveBps: number;
  onEvent?: (event: OnchainOfferEvent) => void;
  now?: () => number;
}

/** What the API shows: the stored record without its bookkeeping. */
export function publicOffer({ pendingSpends: _pendingSpends, ...offer }: StoredOnchainOffer): OnchainOffer {
  return offer;
}

function decodeHex(transactionHex: string): { transaction: TransactionCommon; txid: string } {
  const bytes = hexToBin(transactionHex);
  const transaction = decodeTransaction(bytes);
  if (typeof transaction === 'string') throw new Error(`Transaction does not decode: ${transaction}`);
  return { transaction, txid: hashTransaction(bytes) };
}

/**
 * The on-chain offer book: indexes offers from the chain, matches crossing ones and builds the transactions
 * to post, take and cancel. It holds no keys and no coins. The covenant decides what is allowed, so anyone
 * can run the same thing next to it.
 */
export class OnchainOfferService {
  private readonly options: OnchainOfferServiceOptions;
  private readonly now: () => number;
  private queue: Promise<unknown> = Promise.resolve();

  constructor(options: OnchainOfferServiceOptions) {
    this.options = options;
    this.now = options.now ?? Date.now;
  }

  // -- reads ---------------------------------------------------------------

  list(filter: { seriesId?: string; status?: OnchainOfferStatus; limit?: number } = {}): OnchainOffer[] {
    const status = filter.status ?? 'open';
    const limit = Math.max(1, Math.min(filter.limit ?? 500, MAX_LISTED_ONCHAIN_OFFERS));
    return this.options.store
      .getOnchainOffers()
      .filter((offer) => offer.status === status && (!filter.seriesId || offer.seriesId === filter.seriesId))
      .sort((a, b) => a.seq - b.seq)
      .slice(0, limit)
      .map(publicOffer);
  }

  get(id: string): OnchainOffer | undefined {
    const offer = this.options.store.getOnchainOffer(id);
    return offer && publicOffer(offer);
  }

  // -- helpers -------------------------------------------------------------

  /** Runs offer changes one at a time so a poll, an API call and the matcher never use one coin twice. */
  private exclusive<T>(work: () => Promise<T>): Promise<T> {
    const run = this.queue.then(work, work);
    this.queue = run.catch(() => undefined);
    return run;
  }

  private get addressPrefix(): 'bitcoincash' | 'bchtest' {
    return this.options.network === 'chipnet' ? 'bchtest' : 'bitcoincash';
  }

  private nowSeconds(): number {
    return Math.floor(this.now() / 1000);
  }

  private oracleByKey(publicKey: string): OracleCatalogEntry {
    const entry = this.options.oracleCatalog.find((o) => o.publicKey.toLowerCase() === publicKey);
    if (!entry || !this.options.unitCodes.includes(entry.unitCode)) {
      throw new Error('This offer uses an oracle that is not listed here.');
    }
    return entry;
  }

  private oracleForUnit(unitCode: string): OracleCatalogEntry {
    if (!this.options.unitCodes.includes(unitCode)) throw new Error(`Series currency ${unitCode} is not listed.`);
    const entry = this.options.oracleCatalog.find((o) => o.unitCode === unitCode);
    if (!entry) throw new Error(`No oracle for ${unitCode}.`);
    return entry;
  }

  private async freshTick(oracle: OracleCatalogEntry): Promise<OraclePriceTick> {
    const tick = await this.options.oracleService.getOrFetchLatestTick(oracle.publicKey);
    const age = this.nowSeconds() - tick.messageTimestamp;
    if (age > (MAX_START_TICK_AGE_PERIODS * oracle.attestationPeriodMs) / 1000) {
      throw new Error(`The ${oracle.unitCode} oracle price is ${age} seconds old; try again shortly.`);
    }
    return tick;
  }

  private assertLots(lots: number, oracle: OracleCatalogEntry): void {
    if (!Number.isSafeInteger(lots) || lots < 1 || lots > this.options.maxLots) {
      throw new Error(`lots must be an integer from 1 to ${this.options.maxLots}.`);
    }
    const units = offerShapeForSeries(parseSeriesId(`${oracle.unitCode}-HEDGE-1D`), oracle).nominalUnitsPerLot * lots;
    if (units < oracle.minimumNominalUnits || units > oracle.maximumNominalUnits) {
      throw new Error(
        `${lots} lots is ${units} oracle units; allowed ${oracle.minimumNominalUnits}-${oracle.maximumNominalUnits}.`,
      );
    }
  }

  /** Series of an offer this book lists; throws with the reason otherwise. */
  private assertListable(terms: OfferTerms, satoshis: bigint): string {
    const oracle = this.oracleByKey(terms.oraclePublicKey);
    const seriesId = seriesIdForShape(terms, oracle);
    if (!seriesId) throw new Error('The offer terms match no listed series.');
    this.assertLots(terms.lots, oracle);
    const now = this.nowSeconds();
    if (terms.validUntil <= now) throw new Error('The offer window has already ended.');
    if (terms.validUntil + terms.durationInSeconds > getLatestSafeMaturityTimestamp(oracle)) {
      throw new Error(`${seriesId} could mature after the ${oracle.unitCode} oracle's safe end date.`);
    }
    const required = requiredOfferSatoshis(terms);
    if (satoshis < required) {
      throw new Error(`The offer holds ${satoshis} sats; ${required} are needed to fill it at every accepted price.`);
    }
    return seriesId;
  }

  private async resolveCoins(outpoints: unknown): Promise<
    Array<{ txid: string; vout: number; satoshis: bigint; lockingBytecode: Uint8Array }>
  > {
    if (!Array.isArray(outpoints) || outpoints.length === 0 || outpoints.length > MAX_FUNDING_OUTPOINTS) {
      throw new Error(`fundingOutpoints must list 1-${MAX_FUNDING_OUTPOINTS} "txid:vout" entries.`);
    }
    const parsed = outpoints.map((outpoint) => {
      const match = OUTPOINT_PATTERN.exec(String(outpoint));
      if (!match) throw new Error(`Funding outpoint "${outpoint}" must be lowercase "txid:vout".`);
      return { txid: match[1], vout: Number(match[2]) };
    });
    const inputs = await resolveFundingInputs(this.options.chain, parsed, this.addressPrefix);
    return inputs.map((input) => ({
      txid: input.txid,
      vout: input.vout,
      satoshis: input.satoshis,
      lockingBytecode: hexToBin(input.lockingBytecodeHex),
    }));
  }

  private changeLocking(address: unknown): Uint8Array {
    const text = String(address ?? '');
    if (!text.startsWith(`${this.addressPrefix}:`)) {
      throw new Error(`changeAddress must be a ${this.addressPrefix}: address.`);
    }
    return addressToLocking(text);
  }

  /** Settlement fee outputs for a fill, never more than the short offer's own terms allow. */
  private feeOutputs(shape: OfferShape, startPrice: bigint, lots: number, seed: string, cap?: bigint): Output[] {
    const amounts = hedgeAmounts(shape, startPrice, lots);
    const { feeConfig, oracleService } = this.options;
    const args = {
      contractCollateralSatoshis: amounts.payoutSats,
      nominalUnits: shape.nominalUnitsPerLot * lots,
      startPrice,
      longInputInSatoshis: amounts.longInput,
      durationInSeconds: shape.durationInSeconds,
      bchUsdPrice: oracleService.getBchUsdHumanPrice(),
    };
    const total = calculateOptnHedgeFeeTotalSatoshis({
      ...args,
      bps: feeConfig.bps,
      maxUsd: feeConfig.maxUsd,
      maxSatoshis: feeConfig.maxSatoshis,
      feeMultiplier: feeConfig.feeMultiplier,
    });
    return buildOptnHedgeFeeOutputs({
      ...args,
      rotationSeed: seed,
      config: feeConfig,
      useEnvOverrides: false,
      totalSatoshis: cap !== undefined && total > cap ? cap : total,
    }).map(({ lockingBytecode, valueSatoshis }) => ({ lockingBytecode, valueSatoshis }));
  }

  private signRequest(
    transaction: TransactionCommon,
    sourceOutputs: ReadonlyArray<Input & Output>,
    userPrompt: string,
  ): string {
    return stringify({
      transaction: binToHex(encodeTransaction(transaction)),
      sourceOutputs,
      broadcast: false,
      userPrompt,
    });
  }

  private emit(offer: StoredOnchainOffer): void {
    this.options.onEvent?.({ type: 'onchain_offer_updated', offer: publicOffer(offer) });
  }

  private requireOpen(id: string): StoredOnchainOffer {
    const offer = this.options.store.getOnchainOffer(id);
    if (!offer) throw new Error(`Offer not found: ${id}`);
    if (offer.status !== 'open') throw new Error(`Offer is ${offer.status}.`);
    return offer;
  }

  private coinOf(offer: StoredOnchainOffer): { txid: string; vout: number; satoshis: bigint } {
    return { txid: offer.txid, vout: offer.vout, satoshis: BigInt(offer.satoshis) };
  }

  // -- posting -------------------------------------------------------------

  /** Unsigned funding transaction for a new offer. Nothing is stored; the wallet decides. */
  async prepareOffer(request: PrepareOfferRequest): Promise<PreparedOffer> {
    const spec = parseSeriesId(String(request.seriesId));
    const oracle = this.oracleForUnit(spec.unitCode);
    if (request.side !== 'short' && request.side !== 'long') throw new Error('side must be short or long.');
    this.assertLots(request.lots, oracle);
    const tick = await this.freshTick(oracle);
    const shape = offerShapeForSeries(spec, oracle);
    const terms = buildOfferTerms({
      shape,
      side: request.side,
      ownerPubkey: String(request.ownerPubkey),
      lots: request.lots,
      minFillLots: request.minFillLots,
      limitPremiumBps: request.limitPremiumBps,
      referencePrice: tick.priceValue,
      priceRangeBps: request.priceRangeBps ?? DEFAULT_PRICE_RANGE_BPS,
      nowSeconds: this.nowSeconds(),
      validForSeconds:
        request.validForSeconds ?? Math.min(DEFAULT_VALID_SECONDS, maxOfferWindowSeconds(shape.durationInSeconds)),
      feeBps: offerFeeBpsForShape(shape, this.options.feeConfig),
    });
    const plan = buildOfferFundingTransaction({
      terms,
      coins: await this.resolveCoins(request.fundingOutpoints),
      changeLockingBytecode: this.changeLocking(request.changeAddress),
    });
    this.assertListable(terms, plan.satoshis);
    return {
      terms,
      address: lockingBytecodeToAddress(offerLockingBytecode(terms), this.addressPrefix),
      satoshis: plan.satoshis.toString(),
      unsignedTransactionHex: binToHex(encodeTransaction(plan.transaction)),
      walletConnectRequest: this.signRequest(
        plan.transaction,
        plan.sourceOutputs,
        `OPTN Hedge: post ${spec.id} ${request.side} offer, ${request.lots} lots`,
      ),
    };
  }

  /**
   * Lists an offer from its funding transaction: either a signed transaction to broadcast, or the txid of
   * one already on the network. The terms come from the transaction, never from the caller.
   */
  submitOffer(request: { transactionHex?: string; txid?: string }): Promise<OnchainOffer> {
    return this.exclusive(async () => {
      const { chain, store } = this.options;
      let transactionHex = request.transactionHex?.trim().toLowerCase();
      if (!transactionHex) {
        const txid = String(request.txid ?? '').trim().toLowerCase();
        if (!TXID_PATTERN.test(txid)) throw new Error('Send transactionHex or a 64-character txid.');
        transactionHex = await chain.getRawTransaction(txid);
      }
      const { transaction, txid } = decodeHex(transactionHex);
      if (request.txid && request.txid.trim().toLowerCase() !== txid) {
        throw new Error('The chain returned a different transaction.');
      }
      const terms = transaction.outputs
        .map((output) => decodeOfferAnnouncement(output.lockingBytecode))
        .find((decoded) => decoded !== null);
      if (!terms) throw new Error('The transaction announces no valid offer.');
      const lockingBytecode = binToHex(offerLockingBytecode(terms));
      const vout = transaction.outputs.findIndex((output) => binToHex(output.lockingBytecode) === lockingBytecode);
      if (vout === -1) throw new Error('No output of the transaction holds the announced offer.');
      const existing = store.getOnchainOffer(`${txid}:${vout}`);
      if (existing) return publicOffer(existing);
      const satoshis = transaction.outputs[vout].valueSatoshis;
      const seriesId = this.assertListable(terms, satoshis);
      const address = lockingBytecodeToAddress(transaction.outputs[vout].lockingBytecode, this.addressPrefix);

      if (request.transactionHex) {
        await chain.sendRawTransaction(transactionHex);
      } else {
        const utxos = await chain.getUtxos(address);
        if (!utxos.some((utxo) => utxo.txid === txid && utxo.vout === vout)) {
          throw new Error('The offer coin is already spent.');
        }
      }
      const offer: StoredOnchainOffer = {
        id: `${txid}:${vout}`,
        seriesId,
        terms,
        originalLots: terms.lots,
        status: 'open',
        txid,
        vout,
        satoshis: satoshis.toString(),
        address,
        seq: store.takeOrderSeq(),
        createdAtMs: this.now(),
        fills: [],
        pendingSpends: [],
      };
      await store.saveOnchainOffers([offer]);
      this.emit(offer);
      return publicOffer(offer);
    });
  }

  // -- taking and cancelling -----------------------------------------------

  /** Transaction that fills an offer with the caller's own coins at the offer's limit premium. */
  async prepareTake(id: string, request: TakeOnchainOfferRequest): Promise<PreparedOfferSpend> {
    const offer = this.requireOpen(id);
    const { terms } = offer;
    const oracle = this.oracleByKey(terms.oraclePublicKey);
    const takerPubkey = String(request.takerPubkey);
    if (!/^(02|03)[0-9a-f]{64}$/.test(takerPubkey)) {
      throw new Error('takerPubkey must be a lowercase 33-byte compressed public key.');
    }
    if (takerPubkey === terms.ownerPubkey) throw new Error('This is your own offer; cancel it instead.');
    this.assertLots(request.lots, oracle);
    const tick = await this.freshTick(oracle);
    const verdict = this.options.priceGuard.check(oracle.unitCode, tick.humanPrice);
    if (!verdict.ok) throw new Error(`New contracts are paused: ${verdict.reason}.`);
    if (tick.messageTimestamp < terms.validFrom) {
      throw new Error('This offer is newer than the latest signed price. Try again in about a minute.');
    }
    const startPrice = BigInt(tick.priceValue);
    const coin = this.coinOf(offer);
    const rejection = fillRejection(terms, parseStartMessage(tick.rawMessageHex), request.lots, coin.satoshis);
    if (rejection) throw new Error(`The offer cannot be filled now: ${rejection}.`);

    const offerLeg: FillLeg = { kind: 'offer', terms, coin };
    const takerLeg: FillLeg = {
      kind: 'coins',
      party: { pubkey: takerPubkey, publicKeyHash: hash160(hexToBin(takerPubkey)) },
      coins: await this.resolveCoins(request.fundingOutpoints),
      changeLockingBytecode: this.changeLocking(request.changeAddress),
    };
    const offerIsShort = terms.side === 'short';
    const plan = buildFillTransaction({
      shape: terms,
      short: offerIsShort ? offerLeg : takerLeg,
      long: offerIsShort ? takerLeg : offerLeg,
      start: { messageHex: tick.rawMessageHex, signatureHex: tick.signatureHex },
      lots: request.lots,
      premiumBps: terms.limitPremiumBps,
      feeOutputs: this.feeOutputs(
        terms,
        startPrice,
        request.lots,
        `${offer.txid}:${offer.vout}`,
        offerIsShort ? offerFeeAllowance(terms, startPrice, request.lots) : undefined,
      ),
    });
    return {
      offerId: id,
      unsignedTransactionHex: binToHex(encodeTransaction(plan.transaction)),
      walletConnectRequest: this.signRequest(
        plan.transaction,
        plan.sourceOutputs,
        `OPTN Hedge: take ${request.lots} lots of ${offer.seriesId} (${offerIsShort ? 'long' : 'short'} side)`,
      ),
      takerPaysSatoshis: (offerIsShort ? plan.longPays : plan.shortPays).toString(),
      contractAddress: lockingBytecodeToAddress(p2sh32LockingBytecode(plan.hedgeScript), this.addressPrefix),
      startPrice: tick.priceValue,
    };
  }

  /** Transaction that returns the coins; only the owner's signature completes it. */
  prepareCancel(id: string): PreparedOfferSpend {
    const offer = this.requireOpen(id);
    const plan = buildOfferCancelTransaction({ terms: offer.terms, coin: this.coinOf(offer) });
    return {
      offerId: id,
      unsignedTransactionHex: binToHex(encodeTransaction(plan.transaction)),
      walletConnectRequest: this.signRequest(
        plan.transaction,
        plan.sourceOutputs.map((source) => ({
          ...source,
          contract: {
            abiFunction: OFFER_CANCEL_ABI,
            redeemScript: plan.redeemScript,
            artifact: { contractName: OFFER_CONTRACT_NAME },
          },
        })),
        `OPTN Hedge: cancel ${offer.seriesId} offer; ${plan.transaction.outputs[0].valueSatoshis} sats come back`,
      ),
    };
  }

  /** Checks a signed take or cancel in the BCH VM, broadcasts it and updates the book. */
  submitSpend(id: string, signedTransactionHex: string): Promise<OnchainOffer> {
    return this.exclusive(async () => {
      const offer = this.requireOpen(id);
      const transactionHex = String(signedTransactionHex ?? '').trim().toLowerCase();
      const { transaction } = decodeHex(transactionHex);
      const input = transaction.inputs.find(
        (candidate) =>
          binToHex(candidate.outpointTransactionHash) === offer.txid && candidate.outpointIndex === offer.vout,
      );
      if (!input) throw new Error('The transaction does not spend this offer; it may have been filled meanwhile.');
      const spend = decodeOfferSpend(input.unlockingBytecode);
      if (spend.kind === 'fill') this.assertFillPriceIsCurrent(offer.terms, spend.start);
      const verified = verifyTransaction(transaction, await this.sourceOutputsOf(transaction, offer));
      if (verified !== true) throw new Error(`The signed transaction is not valid: ${verified}`);
      await this.options.chain.sendRawTransaction(transactionHex);
      await this.recordTransaction(transactionHex);
      return publicOffer(this.options.store.getOnchainOffer(id) as StoredOnchainOffer);
    });
  }

  private assertFillPriceIsCurrent(terms: OfferTerms, start: StartMessage): void {
    const latest = this.options.oracleService.getCachedTick(terms.oraclePublicKey);
    if (!latest) throw new Error('No oracle price available to check the fill against.');
    const price = Number(parseStartMessage(start.messageHex).price);
    const movedBps = (Math.abs(price - latest.priceValue) / latest.priceValue) * 10_000;
    if (movedBps > this.options.maxPriceMoveBps) {
      throw new Error('The price moved since this transaction was prepared; prepare it again.');
    }
  }

  private async sourceOutputsOf(transaction: TransactionCommon, offer: StoredOnchainOffer): Promise<Output[]> {
    if (transaction.inputs.length > MAX_SPEND_INPUTS) throw new Error('The transaction has too many inputs.');
    const cache = new Map<string, TransactionCommon>();
    const outputs: Output[] = [];
    for (const input of transaction.inputs) {
      const txid = binToHex(input.outpointTransactionHash);
      if (txid === offer.txid && input.outpointIndex === offer.vout) {
        outputs.push({
          lockingBytecode: offerLockingBytecode(offer.terms),
          valueSatoshis: BigInt(offer.satoshis),
        });
        continue;
      }
      let source = cache.get(txid);
      if (!source) {
        const decoded = decodeHex(await this.options.chain.getRawTransaction(txid));
        if (decoded.txid !== txid) throw new Error(`The chain returned a different transaction for ${txid}.`);
        source = decoded.transaction;
        cache.set(txid, source);
      }
      const output = source.outputs[input.outpointIndex];
      if (!output) throw new Error(`Input ${txid}:${input.outpointIndex} does not exist.`);
      outputs.push(output);
    }
    return outputs;
  }

  // -- indexing ------------------------------------------------------------

  /**
   * Applies a transaction to every open offer it spends: fills (whole or partial), cancels and refunds,
   * whoever built it. A fill also records the AnyHedge contract so it is settled like any other.
   */
  private async recordTransaction(transactionHex: string, premiumBps?: number): Promise<void> {
    const { store } = this.options;
    const { transaction, txid } = decodeHex(transactionHex);
    const open = new Map(
      store
        .getOnchainOffers()
        .filter((offer) => offer.status === 'open')
        .map((offer) => [`${offer.txid}:${offer.vout}`, offer]),
    );
    const updates: StoredOnchainOffer[] = [];
    let contract: MatchedContract | undefined;
    for (const input of transaction.inputs) {
      const offer = open.get(`${binToHex(input.outpointTransactionHash)}:${input.outpointIndex}`);
      if (!offer) continue;
      const spend = decodeOfferSpend(input.unlockingBytecode);
      const pending = {
        txid,
        seenAtMs: this.now(),
        previous: {
          lots: offer.terms.lots,
          txid: offer.txid,
          vout: offer.vout,
          satoshis: offer.satoshis,
          address: offer.address,
        },
      };
      if (spend.kind !== 'fill') {
        updates.push({
          ...offer,
          status: spend.kind === 'cancel' ? 'cancelled' : 'refunded',
          closedTxid: txid,
          pendingSpends: [...offer.pendingSpends, pending],
        });
        continue;
      }
      const contractAddress = lockingBytecodeToAddress(transaction.outputs[0].lockingBytecode, this.addressPrefix);
      const agreedPremium = premiumBps ?? offer.terms.limitPremiumBps;
      contract ??= await this.contractFromFill(offer, spend, transactionHex, contractAddress, agreedPremium);
      if (contract) {
        contract = { ...contract, [offer.terms.side === 'short' ? 'shortOrderId' : 'longOrderId']: offer.id };
      }
      const left = offer.terms.lots - spend.lots;
      const filled: StoredOnchainOffer = {
        ...offer,
        fills: [
          ...offer.fills,
          {
            txid,
            contractAddress,
            lots: spend.lots,
            startPrice: Number(parseStartMessage(spend.start.messageHex).price),
            premiumBps: agreedPremium,
            filledAtMs: this.now(),
          },
        ],
        terms: { ...offer.terms, lots: left },
        pendingSpends: [...offer.pendingSpends, { ...pending, contractAddress }],
      };
      if (left === 0) {
        updates.push({ ...filled, status: 'filled', closedTxid: txid });
        continue;
      }
      const vout = offer.terms.side === 'short' ? 1 : 2;
      const output = transaction.outputs[vout];
      updates.push({
        ...filled,
        txid,
        vout,
        satoshis: output.valueSatoshis.toString(),
        address: lockingBytecodeToAddress(output.lockingBytecode, this.addressPrefix),
      });
    }
    if (updates.length === 0) return;
    await store.saveOnchainOffers(updates, contract);
    for (const offer of updates) this.emit(offer);
    if (contract) this.options.onEvent?.({ type: 'contract_created', contract });
  }

  private async contractFromFill(
    offer: StoredOnchainOffer,
    spend: Extract<OfferSpend, { kind: 'fill' }>,
    transactionHex: string,
    contractAddress: string,
    premiumBps: number,
  ): Promise<MatchedContract | undefined> {
    const known = this.options.store.getContract(contractAddress);
    if (known) return known;
    const oracle = this.oracleByKey(offer.terms.oraclePublicKey);
    const spec = parseSeriesId(offer.seriesId);
    const start = parseStartMessage(spend.start.messageHex);
    const p2pkh = (hash: Uint8Array): string =>
      lockingBytecodeToAddress(hexToBin(`76a914${binToHex(hash)}88ac`), this.addressPrefix);
    const owner = {
      pubkey: offer.terms.ownerPubkey,
      address: p2pkh(hash160(hexToBin(offer.terms.ownerPubkey))),
    };
    const counterparty = { pubkey: spend.counterparty.pubkey, address: p2pkh(spend.counterparty.publicKeyHash) };
    const [short, long] = offer.terms.side === 'short' ? [owner, counterparty] : [counterparty, owner];
    const satsAtStart = hedgeAmounts(offer.terms, start.price, spend.lots).satsAtStart;
    try {
      const compiled = await this.options.anyhedgeService.compileP2PContract({
        offerId: offer.id,
        oraclePublicKey: oracle.publicKey,
        unitCode: oracle.unitCode,
        mode: spec.shape.mode,
        makerSide: 'long',
        takerSide: 'short',
        shortPayoutAddress: short.address,
        longPayoutAddress: long.address,
        shortMutualRedeemPublicKey: short.pubkey,
        longMutualRedeemPublicKey: long.pubkey,
        enableMutualRedemption: true,
        nominalUnits: offer.terms.nominalUnitsPerLot * spend.lots,
        startingOracleMessage: spend.start.messageHex,
        startingOracleSignature: spend.start.signatureHex,
        startPrice: Number(start.price),
        attestationScaling: oracle.attestationScaling,
        maturityTimestamp: BigInt(start.timestamp + offer.terms.durationInSeconds),
        lowLiquidationPriceMultiplier: spec.shape.lowLiquidationPriceMultiplier,
        highLiquidationPriceMultiplier: spec.shape.highLiquidationPriceMultiplier,
        makerPremiumBps: premiumBps,
        premiumSatoshisOverride: (satsAtStart * BigInt(premiumBps)) / 10_000n,
        bchUsdPrice: this.options.oracleService.getBchUsdHumanPrice(),
      });
      if (compiled.contractAddress !== contractAddress) {
        throw new Error(`compiled to ${compiled.contractAddress}`);
      }
      // The covenant fixed the contract output. Fee outputs are up to whoever built the fill, so record
      // the ones that are there.
      const devFeeOutputs = this.feeOutputsIn(transactionHex);
      const contract: MatchedContract = {
        ...compiled,
        devFeeOutputs,
        totalDevFeeSatoshis: devFeeOutputs.reduce((sum, fee) => sum + BigInt(fee.satoshis), 0n).toString(),
        createdAt: this.now(),
        seriesId: offer.seriesId,
        premiumBps,
      };
      const funding = verifyFundingTransaction(transactionHex, contract);
      if (!funding.ok) throw new Error(funding.reason);
      return {
        ...contract,
        status: 'funded',
        fundingTxId: decodeHex(transactionHex).txid,
        fundingOutputIndex: funding.fundingOutputIndex,
        fundingSatoshis: funding.fundingSatoshis.toString(),
        fundingHeight: 0,
        fundingVerifiedAtMs: this.now(),
      };
    } catch (error) {
      console.warn(
        `Fill of offer ${offer.id} created ${contractAddress}, which could not be recorded:`,
        error instanceof Error ? error.message : error,
      );
      return undefined;
    }
  }

  /** The fee outputs a transaction really carries, in the contract record's format. */
  private feeOutputsIn(transactionHex: string): MatchedContract['devFeeOutputs'] {
    const { transaction } = decodeHex(transactionHex);
    const recipients = resolveActiveOptnHedgeRecipients(this.options.feeConfig, false);
    return recipients.flatMap((recipient, index) => {
      const locking = binToHex(recipient.lockingBytecode);
      const output = transaction.outputs.find((candidate) => binToHex(candidate.lockingBytecode) === locking);
      return output
        ? [
            {
              id: `settlement-fee-${index + 1}`,
              name: 'OPTN Settlement Service Fee',
              description: 'OPTN Hedge settlement service fee.',
              address: recipient.address,
              satoshis: output.valueSatoshis.toString(),
            },
          ]
        : [];
    });
  }

  /** Brings every open or recently spent offer in line with the chain. */
  refresh(): Promise<void> {
    return this.exclusive(async () => {
      const watched = this.options.store
        .getOnchainOffers()
        .filter((offer) => offer.status === 'open' || offer.pendingSpends.length > 0);
      for (const { id } of watched) {
        try {
          await this.settlePendingSpends(id);
          await this.followCoin(id);
        } catch (error) {
          console.warn(`Offer ${id} skipped:`, error instanceof Error ? error.message : error);
        }
      }
    });
  }

  /** Forgets confirmed spends; undoes a spend that vanished before it confirmed. */
  private async settlePendingSpends(id: string): Promise<void> {
    const { chain, store } = this.options;
    const offer = store.getOnchainOffer(id);
    if (!offer) return;
    for (const [index, pending] of offer.pendingSpends.entries()) {
      const history = await chain.getHistory(pending.previous.address);
      const entry = history.find((item) => item.txid === pending.txid);
      if (entry && entry.height > 0) continue;
      if (entry || this.now() - pending.seenAtMs < DROPPED_AFTER_MS) {
        if (index > 0) await store.saveOnchainOffers([{ ...offer, pendingSpends: offer.pendingSpends.slice(index) }]);
        return;
      }
      const lost = new Set(offer.pendingSpends.slice(index).map((spend) => spend.txid));
      const { lots, ...coin } = pending.previous;
      const { closedTxid: _closedTxid, ...rest } = offer;
      const restored: StoredOnchainOffer = {
        ...rest,
        ...coin,
        status: 'open',
        terms: { ...offer.terms, lots },
        fills: offer.fills.filter((fill) => !lost.has(fill.txid)),
        pendingSpends: offer.pendingSpends.slice(0, index),
      };
      const contract = pending.contractAddress ? store.getContract(pending.contractAddress) : undefined;
      await store.saveOnchainOffers(
        [restored],
        contract?.status === 'funded'
          ? { ...contract, status: 'voided', fundingIssue: 'The funding transaction was replaced before it confirmed.' }
          : undefined,
      );
      this.emit(restored);
      return;
    }
    if (offer.pendingSpends.length > 0) await store.saveOnchainOffers([{ ...offer, pendingSpends: [] }]);
  }

  /** Finds out how an open offer's coin was spent, if it was. */
  private async followCoin(id: string): Promise<void> {
    const { chain, store } = this.options;
    const offer = store.getOnchainOffer(id);
    if (!offer || offer.status !== 'open') return;
    const utxos = await chain.getUtxos(offer.address);
    if (utxos.some((utxo) => utxo.txid === offer.txid && utxo.vout === offer.vout)) return;
    const history = await chain.getHistory(offer.address);
    for (const { txid } of history) {
      if (txid === offer.txid) continue;
      const transactionHex = await chain.getRawTransaction(txid);
      const spends = decodeHex(transactionHex).transaction.inputs.some(
        (input) => binToHex(input.outpointTransactionHash) === offer.txid && input.outpointIndex === offer.vout,
      );
      if (spends) {
        await this.recordTransaction(transactionHex);
        return;
      }
    }
    const known = history.some((entry) => entry.txid === offer.txid);
    if (!known && offer.pendingSpends.length === 0 && this.now() - offer.createdAtMs > DROPPED_AFTER_MS) {
      const dropped: StoredOnchainOffer = { ...offer, status: 'dropped' };
      await store.saveOnchainOffers([dropped]);
      this.emit(dropped);
    }
  }

  /** Sends expired offers home. The covenant lets anyone do it and fixes the destination. */
  refundExpired(): Promise<number> {
    return this.exclusive(async () => {
      const { chain, store } = this.options;
      const expired = store
        .getOnchainOffers()
        .filter((offer) => offer.status === 'open' && offer.terms.refundTime <= this.nowSeconds());
      if (expired.length === 0) return 0;
      const clock = await chain.getMedianTimePast();
      let refunded = 0;
      for (const offer of expired) {
        // A locktime is final once the median time past is above it.
        if (clock <= offer.terms.refundTime) continue;
        try {
          const plan = buildOfferRefundTransaction({ terms: offer.terms, coin: this.coinOf(offer) });
          const transactionHex = binToHex(encodeTransaction(plan.transaction));
          await chain.sendRawTransaction(transactionHex);
          await this.recordTransaction(transactionHex);
          refunded += 1;
        } catch (error) {
          console.warn(`Refund of offer ${offer.id} failed:`, error instanceof Error ? error.message : error);
        }
      }
      return refunded;
    });
  }

  // -- matching ------------------------------------------------------------

  /** Matches crossing offers in every series at the latest price. Returns the number of contracts created. */
  matchOffers(): Promise<number> {
    return this.exclusive(async () => {
      if (!this.options.engine) return 0;
      const seriesIds = new Set(this.list({ limit: MAX_LISTED_ONCHAIN_OFFERS }).map((offer) => offer.seriesId));
      let created = 0;
      for (const seriesId of seriesIds) {
        try {
          created += await this.matchSeries(seriesId, this.options.engine);
        } catch (error) {
          console.warn(`On-chain matching for ${seriesId} failed:`, error instanceof Error ? error.message : error);
        }
      }
      return created;
    });
  }

  private async matchSeries(seriesId: string, engine: MatchEngine): Promise<number> {
    const { store, oracleService, priceGuard } = this.options;
    const oracle = this.oracleForUnit(parseSeriesId(seriesId).unitCode);
    const tick = oracleService.getCachedTick(oracle.publicKey);
    if (!tick) return 0;
    const start = parseStartMessage(tick.rawMessageHex);
    // Offers wait for the first price signed after they were posted, like every order in a batch.
    const eligible = store
      .getOnchainOffers()
      .filter(
        (offer) =>
          offer.status === 'open' &&
          offer.seriesId === seriesId &&
          offer.createdAtMs < start.timestamp * 1000 &&
          fillRejection(offer.terms, start, offer.terms.lots, BigInt(offer.satoshis)) === null,
      );
    const crossing = (offers: StoredOnchainOffer[]): boolean => {
      const best = (side: ContractSide): number[] =>
        offers.filter((offer) => offer.terms.side === side).map((offer) => offer.terms.limitPremiumBps);
      return Math.max(...best('short')) >= Math.min(...best('long'));
    };
    if (!crossing(eligible)) return 0;
    const verdict = priceGuard.check(oracle.unitCode, tick.humanPrice);
    if (!verdict.ok) {
      console.warn(`${seriesId} not matched: ${verdict.reason}.`);
      return 0;
    }

    const result = await this.clearWithMinimumFills(seriesId, engine, eligible, tick);
    let created = 0;
    for (const fill of result.fills) {
      const short = store.getOnchainOffer(fill.shortOrderId);
      const long = store.getOnchainOffer(fill.longOrderId);
      if (!short || !long || short.status !== 'open' || long.status !== 'open') continue;
      try {
        const plan = buildFillTransaction({
          shape: short.terms,
          short: { kind: 'offer', terms: short.terms, coin: this.coinOf(short) },
          long: { kind: 'offer', terms: long.terms, coin: this.coinOf(long) },
          start: { messageHex: tick.rawMessageHex, signatureHex: tick.signatureHex },
          lots: fill.lots,
          premiumBps: fill.premiumBps,
          feeOutputs: this.feeOutputs(
            short.terms,
            start.price,
            fill.lots,
            `${short.txid}:${short.vout}`,
            offerFeeAllowance(short.terms, start.price, fill.lots),
          ),
        });
        const verified = verifyTransaction(plan.transaction, plan.sourceOutputs);
        if (verified !== true) throw new Error(verified);
        const transactionHex = binToHex(encodeTransaction(plan.transaction));
        await this.options.chain.sendRawTransaction(transactionHex);
        await this.recordTransaction(transactionHex, fill.premiumBps);
        created += 1;
      } catch (error) {
        console.warn(
          `Fill of ${short.id} against ${long.id} failed:`,
          error instanceof Error ? error.message : error,
        );
        // One of the coins may be gone; look before the next round.
        await this.followCoin(short.id).catch(() => undefined);
        await this.followCoin(long.id).catch(() => undefined);
      }
    }
    return created;
  }

  /**
   * Runs the deterministic matching engine, leaves out offers whose pairing would break a minimum fill, and
   * runs again, so the fills are always a uniform-price clearing of the offers left in.
   */
  private async clearWithMinimumFills(
    seriesId: string,
    engine: MatchEngine,
    offers: StoredOnchainOffer[],
    tick: OraclePriceTick,
  ): Promise<EngineBatchResult> {
    let candidates = offers;
    for (let round = 0; ; round += 1) {
      const result = await engine.clear({
        seriesId,
        openOracleSequence: tick.priceSequence - 1,
        clearingOracleSequence: tick.priceSequence,
        clearingOracleTimestamp: tick.messageTimestamp,
        clearingOracleMessageHex: tick.rawMessageHex,
        previousClearingPremiumBps: null,
        orders: candidates.map(toEngineOrder),
        cancels: [],
      });
      const terms = new Map(candidates.map((offer) => [offer.id, offer.terms]));
      const left = new Map(candidates.map((offer) => [offer.id, offer.terms.lots]));
      const dropped = new Set<string>();
      for (const { shortOrderId, longOrderId, lots } of result.fills) {
        for (const [id, counterparty] of [
          [shortOrderId, longOrderId],
          [longOrderId, shortOrderId],
        ]) {
          const remaining = left.get(id) ?? 0;
          const minimum = terms.get(id)?.minFillLots ?? 1;
          if (lots !== remaining && lots < minimum) {
            // Leave out a counterparty that is too small for this offer anyway, so that small offers cannot
            // keep a large one from matching. Later rounds drop the strict offer, which ends quickly.
            const tooSmall = (terms.get(counterparty)?.lots ?? 0) < minimum;
            dropped.add(tooSmall && round < MAX_LENIENT_ROUNDS ? counterparty : id);
          }
          left.set(id, remaining - lots);
        }
      }
      if (dropped.size === 0) return result;
      candidates = candidates.filter((offer) => !dropped.has(offer.id));
    }
  }
}

function toEngineOrder(offer: StoredOnchainOffer): EngineOrder {
  return {
    id: offer.id,
    seriesId: offer.seriesId,
    side: offer.terms.side,
    lots: offer.terms.lots,
    limitPremiumBps: offer.terms.limitPremiumBps,
    traderPubkey: offer.terms.ownerPubkey,
    receivedAtMs: offer.createdAtMs,
    seq: offer.seq,
    fundingOutpoints: [`${offer.txid}:${offer.vout}`],
    // The engine only needs a token here; the coins themselves prove the offer.
    signature: 'onchain',
  };
}
