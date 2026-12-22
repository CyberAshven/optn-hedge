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
  OfferFillError,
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
  offerFixedCostSatoshis,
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
import type { Absence, StateStore, StoredOnchainOffer } from '../store.js';
import type { AnyHedgeService } from './anyhedgeService.js';
import { verifyTransaction } from './bchVm.js';
import type { BchNetwork, ChainClient } from './chainClient.js';
import { findOtherCoin, moveToCoin, spendsCoin } from './contractCoins.js';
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
/** A spend or funding transaction the chain does not show for this long, at this many looks in a row, is gone. */
const GONE_AFTER_MS = 10 * 60_000;
const GONE_AFTER_LOOKS = 5;
/** A dropped offer may still turn up, for example when a chain server was behind. Keep looking this long. */
const LOOK_FOR_DROPPED_SECONDS = 7 * 86_400;
/** An offer is listed while its price range comes within this factor of the current price. */
const MAX_PRICE_DISTANCE = 2;
/** Engine runs per series and price that leave offers in for longer, before all strict ones are left out. */
const MAX_CLEARING_RUNS = 30;
/** Times one price is matched again after leaving out an offer that could not be filled. */
const MAX_MATCH_ROUNDS = 10;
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
export function publicOffer({
  pendingSpends: _pendingSpends,
  confirmedTxid: _confirmedTxid,
  absent: _absent,
  ...offer
}: StoredOnchainOffer): OnchainOffer {
  return offer;
}

/** Most attractive to a taker first, then oldest first. */
function byPriority(a: OnchainOffer, b: OnchainOffer): number {
  const cost = ({ terms }: OnchainOffer): number =>
    terms.side === 'short' ? -terms.limitPremiumBps : terms.limitPremiumBps;
  return cost(a) - cost(b) || a.seq - b.seq;
}

/**
 * Leaves out offers whose minimum fill is larger than every counterparty they cross with. Leaving one out can
 * strand another, so this repeats until none is left to remove.
 */
function withReachableMinimum(offers: StoredOnchainOffer[]): StoredOnchainOffer[] {
  const reachable = (side: ContractSide): StoredOnchainOffer[] => {
    // In this order the counterparties a side crosses with only grow.
    const key = ({ terms }: StoredOnchainOffer): number =>
      side === 'short' ? terms.limitPremiumBps : -terms.limitPremiumBps;
    const sorted = [...offers].sort((a, b) => key(a) - key(b));
    const others = sorted.filter((offer) => offer.terms.side !== side);
    // The largest counterparty, and the largest of another owner: nobody trades with themselves.
    let largest = { owner: '', lots: 0 };
    let runnerUp = 0;
    let next = 0;
    return sorted
      .filter((offer) => offer.terms.side === side)
      .filter((offer) => {
        for (; next < others.length && key(others[next]) <= key(offer); next += 1) {
          const { ownerPubkey: owner, lots } = others[next].terms;
          if (lots > largest.lots) {
            if (owner !== largest.owner) runnerUp = largest.lots;
            largest = { owner, lots };
          } else if (owner !== largest.owner) {
            runnerUp = Math.max(runnerUp, lots);
          }
        }
        const available = largest.owner === offer.terms.ownerPubkey ? runnerUp : largest.lots;
        return available >= Math.min(offer.terms.minFillLots, offer.terms.lots);
      });
  };
  const kept = new Set([...reachable('short'), ...reachable('long')]);
  return kept.size === offers.length ? offers : withReachableMinimum(offers.filter((offer) => kept.has(offer)));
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
    const offers = this.options.store
      .getOnchainOffers()
      .filter((offer) => offer.status === status && (!filter.seriesId || offer.seriesId === filter.seriesId))
      .sort(byPriority);
    // Offers nobody can take now come last, so they cannot crowd the others out of a full list.
    const [now, later] = [true, false].map((wanted) =>
      offers.filter((offer) => this.canBeTakenNow(offer) === wanted),
    );
    return [...now, ...later].slice(0, limit).map(publicOffer);
  }

  private canBeTakenNow({ terms, absent }: StoredOnchainOffer): boolean {
    const price = this.options.oracleService.getCachedTick(terms.oraclePublicKey)?.priceValue;
    if (absent || terms.validUntil <= this.nowSeconds()) return false;
    return price === undefined || (terms.minStartPrice <= price && price <= terms.maxStartPrice);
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
  private async assertListable(terms: OfferTerms, satoshis: bigint): Promise<string> {
    const oracle = this.oracleByKey(terms.oraclePublicKey);
    const seriesId = seriesIdForShape(terms, oracle);
    if (!seriesId) throw new Error('The offer terms match no listed series.');
    this.assertLots(terms.lots, oracle);
    const now = this.nowSeconds();
    if (terms.validUntil <= now) throw new Error('The offer window has already ended.');
    const longestWindow = maxOfferWindowSeconds(terms, terms.side);
    if (terms.refundTime - terms.validFrom > longestWindow) {
      throw new Error(`An offer on this side of ${seriesId} may rest for at most ${longestWindow} seconds.`);
    }
    if (terms.validUntil + terms.durationInSeconds > getLatestSafeMaturityTimestamp(oracle)) {
      throw new Error(`${seriesId} could mature after the ${oracle.unitCode} oracle's safe end date.`);
    }
    const required = requiredOfferSatoshis(terms);
    if (satoshis < required) {
      throw new Error(`The offer holds ${satoshis} sats; ${required} are needed to fill it at every accepted price.`);
    }
    // An offer nobody can fill would only stand in the way of the others.
    const fixedCosts = offerFixedCostSatoshis(terms.side);
    if (terms.fixedCostSatoshis < fixedCosts) {
      throw new Error(`fixedCostSatoshis is ${terms.fixedCostSatoshis}; a fill needs ${fixedCosts}.`);
    }
    const { priceValue } = await this.options.oracleService.getOrFetchLatestTick(oracle.publicKey);
    if (
      terms.minStartPrice > priceValue * MAX_PRICE_DISTANCE ||
      terms.maxStartPrice * MAX_PRICE_DISTANCE < priceValue
    ) {
      throw new Error('The accepted price range is too far from the current price.');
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
        request.validForSeconds ?? Math.min(DEFAULT_VALID_SECONDS, maxOfferWindowSeconds(shape, request.side)),
      feeBps: offerFeeBpsForShape(shape, this.options.feeConfig),
    });
    const plan = buildOfferFundingTransaction({
      terms,
      coins: await this.resolveCoins(request.fundingOutpoints),
      changeLockingBytecode: this.changeLocking(request.changeAddress),
    });
    await this.assertListable(terms, plan.satoshis);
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
      if (existing && existing.status !== 'dropped') return publicOffer(existing);
      const satoshis = transaction.outputs[vout].valueSatoshis;
      const seriesId = await this.assertListable(terms, satoshis);
      const address = lockingBytecodeToAddress(transaction.outputs[vout].lockingBytecode, this.addressPrefix);

      if (request.transactionHex) {
        await chain.sendRawTransaction(transactionHex);
      } else {
        const utxos = await chain.getUtxos(address);
        if (!utxos.some((utxo) => utxo.txid === txid && utxo.vout === vout)) {
          throw new Error('The offer coin is already spent.');
        }
      }
      if (existing) {
        await this.followCoin(existing.id);
        return publicOffer(store.getOnchainOffer(existing.id) as StoredOnchainOffer);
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
    // The owner can put any `validFrom` in the terms, so also go by when the offer showed up here. Otherwise
    // whoever sees the market move first could post an offer and have it taken at the price before the move.
    if (tick.messageTimestamp < terms.validFrom || tick.messageTimestamp * 1000 <= offer.createdAtMs) {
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
    const contractAddress = lockingBytecodeToAddress(p2sh32LockingBytecode(plan.hedgeScript), this.addressPrefix);
    if (this.isContractInUse(contractAddress)) {
      throw new Error('You already opened this same contract at this price. Try again in about a minute.');
    }
    return {
      offerId: id,
      unsignedTransactionHex: binToHex(encodeTransaction(plan.transaction)),
      walletConnectRequest: this.signRequest(
        plan.transaction,
        plan.sourceOutputs,
        `OPTN Hedge: take ${request.lots} lots of ${offer.seriesId} (${offerIsShort ? 'long' : 'short'} side)`,
      ),
      takerPaysSatoshis: (offerIsShort ? plan.longPays : plan.shortPays).toString(),
      contractAddress,
      startPrice: tick.priceValue,
    };
  }

  /**
   * The same two keys, size and price message always give the same contract address. Two such fills would share
   * it, so ours wait for the next price. Fills others make are still followed, see `contractCoins.ts`.
   */
  private isContractInUse(contractAddress: string): boolean {
    const contract = this.options.store.getContract(contractAddress);
    return contract !== undefined && contract.status !== 'voided';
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
    await store.saveOnchainOffers(updates, contract ? [contract] : []);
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
    if (known && known.status !== 'voided') {
      const { txid } = decodeHex(transactionHex);
      const seen = known.earlierSettlements?.some((settlement) => settlement.fundingTxId === txid);
      if (known.status !== 'settled' || known.fundingTxId === txid || seen) return known;
      return moveToCoin(known, { txid, vout: known.fundingOutputIndex ?? 0 });
    }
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

  /**
   * Brings every open or recently spent offer in line with the chain. Takes the lock once per offer, so posting,
   * taking and matching do not wait for the whole book.
   */
  async refresh(): Promise<void> {
    const lookUntil = this.nowSeconds() - LOOK_FOR_DROPPED_SECONDS;
    const watched = this.options.store
      .getOnchainOffers()
      .filter(
        (offer) =>
          offer.status === 'open' ||
          offer.pendingSpends.length > 0 ||
          (offer.status === 'dropped' && offer.terms.refundTime > lookUntil),
      );
    for (const { id } of watched) {
      try {
        await this.exclusive(async () => {
          await this.settlePendingSpends(id);
          await this.followCoin(id);
        });
      } catch (error) {
        console.warn(`Offer ${id} skipped:`, error instanceof Error ? error.message : error);
      }
    }
  }

  private absence(previous: Absence | undefined): Absence {
    return { sinceMs: previous?.sinceMs ?? this.now(), looks: (previous?.looks ?? 0) + 1 };
  }

  /** One empty answer proves nothing: a chain server may be restarting, behind, or a different one than before. */
  private isGone({ sinceMs, looks }: Absence): boolean {
    return looks >= GONE_AFTER_LOOKS && this.now() - sinceMs >= GONE_AFTER_MS;
  }

  /** Forgets confirmed spends; undoes a spend that vanished before it confirmed. */
  private async settlePendingSpends(id: string): Promise<void> {
    const { chain, store } = this.options;
    const offer = store.getOnchainOffer(id);
    if (!offer) return;
    let { confirmedTxid } = offer;
    for (const [index, pending] of offer.pendingSpends.entries()) {
      const history = await chain.getHistory(pending.previous.address);
      const entry = history.find((item) => item.txid === pending.txid);
      if (entry && entry.height > 0) {
        confirmedTxid = pending.txid;
        continue;
      }
      const { absent: seenAbsent, ...spend } = pending;
      const absent = entry ? undefined : this.absence(seenAbsent);
      if (!absent || !this.isGone(absent)) {
        if (index > 0 || absent || seenAbsent) {
          const waiting = absent ? { ...spend, absent } : spend;
          const pendingSpends = [waiting, ...offer.pendingSpends.slice(index + 1)];
          await store.saveOnchainOffers([{ ...offer, confirmedTxid, pendingSpends }]);
        }
        return;
      }
      const lost = offer.pendingSpends.slice(index);
      const lostTxids = new Set(lost.map((item) => item.txid));
      const { lots, ...coin } = pending.previous;
      const { closedTxid: _closedTxid, ...rest } = offer;
      const restored: StoredOnchainOffer = {
        ...rest,
        ...coin,
        confirmedTxid,
        status: 'open',
        terms: { ...offer.terms, lots },
        fills: offer.fills.filter((fill) => !lostTxids.has(fill.txid)),
        pendingSpends: offer.pendingSpends.slice(0, index),
      };
      const contracts: MatchedContract[] = [];
      for (const { txid, contractAddress } of lost) {
        const contract = contractAddress ? store.getContract(contractAddress) : undefined;
        if (contract?.status !== 'funded' || contract.fundingTxId !== txid) continue;
        const other = await findOtherCoin(chain, contract);
        contracts.push(
          other
            ? moveToCoin(contract, other)
            : {
                ...contract,
                status: 'voided',
                fundingIssue: 'The funding transaction was replaced before it confirmed.',
              },
        );
      }
      await store.saveOnchainOffers([restored], contracts);
      this.emit(restored);
      return;
    }
    if (offer.pendingSpends.length > 0) {
      await store.saveOnchainOffers([{ ...offer, confirmedTxid, pendingSpends: [] }]);
    }
  }

  /** Finds out how an open offer's coin was spent, if it was. A dropped offer that shows up again reopens. */
  private async followCoin(id: string): Promise<void> {
    const { chain, store } = this.options;
    const offer = store.getOnchainOffer(id);
    if (!offer || (offer.status !== 'open' && offer.status !== 'dropped')) return;
    const save = async (change: Partial<StoredOnchainOffer>): Promise<void> => {
      const updated: StoredOnchainOffer = { ...offer, ...change };
      await store.saveOnchainOffers([updated]);
      if (updated.status !== offer.status) this.emit(updated);
    };
    const isHere = async (confirmedTxid = offer.confirmedTxid): Promise<void> => {
      if (offer.status === 'open' && !offer.absent && offer.confirmedTxid === confirmedTxid) return;
      await save({ status: 'open', absent: undefined, confirmedTxid });
    };

    const utxos = await chain.getUtxos(offer.address);
    const coin = utxos.find((utxo) => utxo.txid === offer.txid && utxo.vout === offer.vout);
    if (coin) return isHere(coin.height > 0 ? offer.txid : undefined);
    const history = await chain.getHistory(offer.address);
    for (const { txid } of history) {
      if (txid === offer.txid) continue;
      const transactionHex = await chain.getRawTransaction(txid);
      if (spendsCoin(transactionHex, offer)) {
        await isHere();
        await this.recordTransaction(transactionHex);
        return;
      }
    }
    if (history.some((entry) => entry.txid === offer.txid)) return isHere();
    if (offer.status === 'dropped' || offer.pendingSpends.length > 0 || offer.confirmedTxid === offer.txid) return;
    const absent = this.absence(offer.absent);
    await save(this.isGone(absent) ? { status: 'dropped', absent: undefined } : { absent });
  }

  /** Sends expired offers home. The covenant lets anyone do it and fixes the destination. */
  async refundExpired(): Promise<number> {
    const { chain, store } = this.options;
    const isExpired = (offer: StoredOnchainOffer): boolean =>
      offer.status === 'open' && offer.terms.refundTime <= this.nowSeconds();
    const expired = store.getOnchainOffers().filter(isExpired);
    if (expired.length === 0) return 0;
    const clock = await chain.getMedianTimePast();
    let refunded = 0;
    for (const { id, terms } of expired) {
      // A locktime is final once the median time past is above it.
      if (clock <= terms.refundTime) continue;
      try {
        await this.exclusive(async () => {
          const offer = store.getOnchainOffer(id);
          if (!offer || !isExpired(offer)) return;
          const plan = buildOfferRefundTransaction({ terms: offer.terms, coin: this.coinOf(offer) });
          const transactionHex = binToHex(encodeTransaction(plan.transaction));
          await chain.sendRawTransaction(transactionHex);
          await this.recordTransaction(transactionHex);
          refunded += 1;
        });
      } catch (error) {
        console.warn(`Refund of offer ${id} failed:`, error instanceof Error ? error.message : error);
      }
    }
    return refunded;
  }

  // -- matching ------------------------------------------------------------

  /** Matches crossing offers in every series at the latest price. Returns the number of contracts created. */
  matchOffers(): Promise<number> {
    return this.exclusive(async () => {
      if (!this.options.engine) return 0;
      const open = this.options.store.getOnchainOffers().filter((offer) => offer.status === 'open');
      const seriesIds = new Set(open.map((offer) => offer.seriesId));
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
    const eligible = (leftOut: ReadonlySet<string>): StoredOnchainOffer[] =>
      store
        .getOnchainOffers()
        .filter(
          (offer) =>
            offer.status === 'open' &&
            !offer.absent &&
            offer.seriesId === seriesId &&
            offer.createdAtMs < start.timestamp * 1000 &&
            !leftOut.has(offer.id) &&
            fillRejection(offer.terms, start, offer.terms.lots, BigInt(offer.satoshis)) === null,
        );
    const crossing = (offers: StoredOnchainOffer[]): boolean => {
      const best = (side: ContractSide): number[] =>
        offers.filter((offer) => offer.terms.side === side).map((offer) => offer.terms.limitPremiumBps);
      return Math.max(...best('short')) >= Math.min(...best('long'));
    };

    // An offer that turns out not to be fillable is left out and the rest is cleared again, so that one bad
    // offer never stops the others.
    const leftOut = new Set<string>();
    let created = 0;
    for (let round = 0; round < MAX_MATCH_ROUNDS; round += 1) {
      const offers = eligible(leftOut);
      if (!crossing(offers)) return created;
      const verdict = priceGuard.check(oracle.unitCode, tick.humanPrice);
      if (!verdict.ok) {
        console.warn(`${seriesId} not matched: ${verdict.reason}.`);
        return created;
      }
      const result = await this.clearWithMinimumFills(seriesId, engine, offers, tick);
      const known = leftOut.size;
      for (const fill of result.fills) {
        const failed = await this.fillPair(fill, tick);
        if (failed.length === 0) created += 1;
        for (const id of failed) leftOut.add(id);
      }
      if (leftOut.size === known) return created;
    }
    return created;
  }

  /** Fills one short offer against one long offer. Returns the offers to leave out of this price when it fails. */
  private async fillPair(fill: EngineBatchResult['fills'][number], tick: OraclePriceTick): Promise<string[]> {
    const { store } = this.options;
    const short = store.getOnchainOffer(fill.shortOrderId);
    const long = store.getOnchainOffer(fill.longOrderId);
    const ids = [fill.shortOrderId, fill.longOrderId];
    if (short?.status !== 'open' || long?.status !== 'open') return this.unusable(ids);
    const startPrice = BigInt(tick.priceValue);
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
          startPrice,
          fill.lots,
          `${short.txid}:${short.vout}`,
          offerFeeAllowance(short.terms, startPrice, fill.lots),
        ),
      });
      const address = lockingBytecodeToAddress(p2sh32LockingBytecode(plan.hedgeScript), this.addressPrefix);
      // The same pair at the same price and size again: the next price gives it a contract of its own.
      if (this.isContractInUse(address)) return [long.id];
      const verified = verifyTransaction(plan.transaction, plan.sourceOutputs);
      if (verified !== true) throw new Error(verified);
      const transactionHex = binToHex(encodeTransaction(plan.transaction));
      await this.options.chain.sendRawTransaction(transactionHex);
      await this.recordTransaction(transactionHex, fill.premiumBps);
      return [];
    } catch (error) {
      console.warn(`Fill of ${short.id} against ${long.id} failed:`, error instanceof Error ? error.message : error);
      if (error instanceof OfferFillError) return [error.side === 'short' ? short.id : long.id];
      // Most likely one of the coins is gone. If so, the other offer can still match in this round.
      for (const id of ids) await this.followCoin(id).catch(() => undefined);
      const unusable = this.unusable(ids);
      return unusable.length > 0 ? unusable : ids;
    }
  }

  /** Those of `ids` that are closed, or whose coin the chain does not show. */
  private unusable(ids: string[]): string[] {
    return ids.filter((id) => {
      const offer = this.options.store.getOnchainOffer(id);
      return offer?.status !== 'open' || offer.absent !== undefined;
    });
  }

  /**
   * Runs the deterministic matching engine and leaves offers out until no fill breaks a minimum, so the fills are
   * always a uniform-price clearing of the offers left in. A strict offer first gets the chance to match without
   * the counterparties that are too small for it. If that does not fill it, it is left out itself and the small
   * ones come back, so neither can keep the other from matching.
   */
  private async clearWithMinimumFills(
    seriesId: string,
    engine: MatchEngine,
    offers: StoredOnchainOffer[],
    tick: OraclePriceTick,
  ): Promise<EngineBatchResult> {
    const terms = new Map(offers.map((offer) => [offer.id, offer.terms]));
    const clear = (candidates: StoredOnchainOffer[]): Promise<EngineBatchResult> =>
      engine.clear({
        seriesId,
        openOracleSequence: tick.priceSequence - 1,
        clearingOracleSequence: tick.priceSequence,
        clearingOracleTimestamp: tick.messageTimestamp,
        clearingOracleMessageHex: tick.rawMessageHex,
        previousClearingPremiumBps: null,
        orders: candidates.map(toEngineOrder),
        cancels: [],
      });
    /** Fills smaller than what one side accepts, as [strict offer, counterparty]. */
    const tooSmall = (result: EngineBatchResult): Array<[string, string]> => {
      const left = new Map(offers.map((offer) => [offer.id, offer.terms.lots]));
      return result.fills.flatMap(({ shortOrderId, longOrderId, lots }) => {
        const pairs: Array<[string, string]> = [
          [shortOrderId, longOrderId],
          [longOrderId, shortOrderId],
        ];
        return pairs.filter(([id]) => {
          const remaining = left.get(id) ?? 0;
          left.set(id, remaining - lots);
          return lots !== remaining && lots < (terms.get(id)?.minFillLots ?? 1);
        });
      });
    };

    const strictLeftOut = new Set<string>();
    let candidates = withReachableMinimum(offers);
    /** Strict offers that had smaller counterparties left out for them. */
    let favoured = new Set<string>();
    for (let run = 0; run < MAX_CLEARING_RUNS; run += 1) {
      const result = await clear(candidates);
      const broken = tooSmall(result);
      const small = new Set<string>();
      const hopeless = new Set<string>();
      for (const [strict, counterparty] of broken) {
        if ((terms.get(counterparty)?.lots ?? 0) < (terms.get(strict)?.minFillLots ?? 1)) {
          small.add(counterparty);
          favoured.add(strict);
        } else {
          hopeless.add(strict);
        }
      }
      if (broken.length === 0) {
        const filled = new Set(result.fills.flatMap((fill) => [fill.shortOrderId, fill.longOrderId]));
        for (const id of favoured) if (!filled.has(id)) hopeless.add(id);
        if (hopeless.size === 0) return result;
      }
      if (hopeless.size === 0) {
        candidates = candidates.filter((offer) => !small.has(offer.id));
        continue;
      }
      for (const id of hopeless) strictLeftOut.add(id);
      favoured = new Set();
      candidates = withReachableMinimum(offers.filter((offer) => !strictLeftOut.has(offer.id)));
    }
    // Without minimum fills nothing can break one, so this always ends.
    return clear(offers.filter((offer) => offer.terms.minFillLots === 1));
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
