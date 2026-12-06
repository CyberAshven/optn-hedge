import crypto from 'node:crypto';
import { cashAddressToLockingBytecode } from '@bitauth/libauth';
import {
  DEFAULT_ESTIMATED_MINER_FEE_SATS,
  ORACLE_CATALOG,
  buildOptnHedgeFeeOutputs,
  computeContractEconomyFromCollateral,
  toAnyHedgeContractFees,
  type CreateOfferRequest,
  type EnrichedP2POffer,
  type MatchedContract,
  type OptnHedgeFeeConfig,
  type OracleCatalogEntry,
  type P2POffer,
  type RegisterFundingRequest,
  type TakeOfferRequest,
} from '@optn-hedge/shared';
import type { StateStore, StoredOfferRecord } from '../store.js';
import type { AnyHedgeService } from './anyhedgeService.js';
import type { OracleService } from './oracleService.js';

export type OrderbookEvent =
  | { type: 'offer_created'; offer: EnrichedP2POffer }
  | { type: 'offer_cancelled'; offerId: string }
  | { type: 'offer_matched'; offerId: string; contract: MatchedContract }
  | { type: 'contract_updated'; contract: MatchedContract };

export function validateCashAddress(address: string): string {
  const trimmed = address.trim();
  if (!trimmed.toLowerCase().startsWith('bitcoincash:')) {
    throw new Error('Address must start with bitcoincash:');
  }
  const decoded = cashAddressToLockingBytecode(trimmed);
  if (typeof decoded === 'string' || decoded.bytecode.length === 0) {
    throw new Error(`Invalid Bitcoin Cash address: ${trimmed}`);
  }
  return trimmed;
}

export function validateCompressedPubkey(pubkeyHex: string): string {
  const clean = pubkeyHex.trim().toLowerCase();
  if (!/^(02|03)[0-9a-f]{64}$/.test(clean)) {
    throw new Error(
      'Mutual redemption public key must be a 33-byte compressed hex key (starts with 02 or 03, 66 hex chars).',
    );
  }
  return clean;
}

export class OrderbookService {
  private readonly store: StateStore;
  private readonly oracleService: OracleService;
  private readonly anyhedgeService: AnyHedgeService;
  private readonly feeConfig: OptnHedgeFeeConfig;
  private readonly catalog: Map<string, OracleCatalogEntry>;
  private readonly onEvent?: (event: OrderbookEvent) => void;
  private readonly matchingLocks = new Set<string>();

  constructor(args: {
    store: StateStore;
    oracleService: OracleService;
    anyhedgeService: AnyHedgeService;
    feeConfig: OptnHedgeFeeConfig;
    oracleCatalog?: ReadonlyArray<OracleCatalogEntry>;
    onEvent?: (event: OrderbookEvent) => void;
  }) {
    this.store = args.store;
    this.oracleService = args.oracleService;
    this.anyhedgeService = args.anyhedgeService;
    this.feeConfig = args.feeConfig;
    this.onEvent = args.onEvent;
    this.catalog = new Map(
      (args.oracleCatalog ?? ORACLE_CATALOG).map((entry) => [
        entry.publicKey.toLowerCase(),
        entry,
      ]),
    );
  }

  private resolveOracle(publicKey: string): OracleCatalogEntry {
    const found = this.catalog.get(publicKey.trim().toLowerCase());
    if (!found) {
      throw new Error(`Unsupported oracle public key: ${publicKey}`);
    }
    return found;
  }

  private toPublicOffer(record: StoredOfferRecord): P2POffer {
    const { cancelToken: _omitted, ...offer } = record;
    return offer;
  }

  enrichOffer(record: StoredOfferRecord): EnrichedP2POffer {
    const offer = this.toPublicOffer(record);
    const entry = this.resolveOracle(offer.oraclePublicKey);
    const cached = this.oracleService.getCachedTick(offer.oraclePublicKey);
    const startPrice =
      cached?.priceValue ??
      Math.max(100, Math.round(350 * entry.attestationScaling));

    const economy = computeContractEconomyFromCollateral({
      startPrice,
      mode: offer.mode,
      side: offer.makerSide,
      collateralBch: offer.collateralBch,
      lowLiquidationPriceMultiplier: offer.lowLiquidationPriceMultiplier,
      highLiquidationPriceMultiplier: offer.highLiquidationPriceMultiplier,
      minimumNominalUnits: entry.minimumNominalUnits,
      maximumNominalUnits: entry.maximumNominalUnits,
    });

    const makerSats =
      offer.makerSide === 'short'
        ? economy.shortInputInSatoshis
        : economy.longInputInSatoshis;
    const takerSats =
      offer.takerSide === 'short'
        ? economy.shortInputInSatoshis
        : economy.longInputInSatoshis;

    const feeOutputsRaw = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: economy.payoutSats,
      nominalUnits: economy.nominalUnits,
      startPrice: economy.startPrice,
      longInputInSatoshis: economy.longInputInSatoshis,
      durationInSeconds: offer.durationInSeconds,
      bchUsdPrice: this.oracleService.getBchUsdHumanPrice(),
      rotationSeed: offer.id,
      config: this.feeConfig,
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

    return {
      ...offer,
      estimatedStartPrice: startPrice,
      estimatedHumanStartPrice: startPrice / entry.attestationScaling,
      estimatedNominalUnits: economy.nominalUnits,
      estimatedMakerInputSatoshis: makerSats.toString(),
      estimatedTakerInputSatoshis: (
        takerSats +
        DEFAULT_ESTIMATED_MINER_FEE_SATS
      ).toString(),
      estimatedTotalDevFeeSatoshis: totalDevFee.toString(),
      devFeeOutputs,
    };
  }

  async createOffer(
    req: CreateOfferRequest,
  ): Promise<{ offer: EnrichedP2POffer; cancelToken: string }> {
    const entry = this.resolveOracle(req.oraclePublicKey);
    const makerAddress = validateCashAddress(req.makerAddress);
    const makerPubkey = validateCompressedPubkey(
      req.makerMutualRedeemPublicKey,
    );

    if (!Number.isFinite(req.collateralBch) || req.collateralBch <= 0.0005) {
      throw new Error('collateralBch must be greater than 0.0005 BCH.');
    }
    if (
      req.durationInSeconds < entry.minimumDurationInSeconds ||
      req.durationInSeconds > entry.maximumDurationInSeconds
    ) {
      throw new Error(
        `Duration must be between ${entry.minimumDurationInSeconds}s and ${entry.maximumDurationInSeconds}s.`,
      );
    }
    if (
      req.lowLiquidationPriceMultiplier <= 0.05 ||
      req.lowLiquidationPriceMultiplier >= 0.99
    ) {
      throw new Error(
        'lowLiquidationPriceMultiplier must be between 0.05 and 0.99.',
      );
    }
    if (
      req.highLiquidationPriceMultiplier <= 1.01 ||
      req.highLiquidationPriceMultiplier > 20
    ) {
      throw new Error(
        'highLiquidationPriceMultiplier must be between 1.01 and 20.',
      );
    }

    const makerPremiumBps = Math.round(req.makerPremiumBps ?? 0);
    if (makerPremiumBps < -500 || makerPremiumBps > 500) {
      throw new Error('makerPremiumBps must be between -500 and +500 bps.');
    }

    const now = Date.now();
    const expiresInMs =
      Math.min(
        Math.max(req.expiresInSeconds ?? 86_400, 300),
        7 * 86_400,
      ) * 1000;

    const record: StoredOfferRecord = {
      id: `optn_${crypto.randomUUID().slice(0, 12)}`,
      oraclePublicKey: entry.publicKey,
      unitCode: entry.unitCode,
      makerSide: req.makerSide,
      takerSide: req.makerSide === 'short' ? 'long' : 'short',
      mode: req.mode,
      makerAddress,
      makerMutualRedeemPublicKey: makerPubkey,
      collateralBch: req.collateralBch,
      lowLiquidationPriceMultiplier: req.lowLiquidationPriceMultiplier,
      highLiquidationPriceMultiplier: req.highLiquidationPriceMultiplier,
      durationInSeconds: Math.round(req.durationInSeconds),
      makerPremiumBps,
      enableMutualRedemption: req.enableMutualRedemption ?? true,
      status: 'open',
      createdAt: now,
      expiresAt: now + expiresInMs,
      cancelToken: crypto.randomBytes(24).toString('hex'),
    };

    await this.store.saveOffer(record);
    const enriched = this.enrichOffer(record);
    this.onEvent?.({ type: 'offer_created', offer: enriched });
    return { offer: enriched, cancelToken: record.cancelToken };
  }

  listOpenOffers(filters?: {
    oraclePublicKey?: string;
    takerSide?: 'short' | 'long';
    mode?: string;
  }): EnrichedP2POffer[] {
    const now = Date.now();
    const records = this.store.getOffers().filter((o) => {
      if (o.status !== 'open') return false;
      if (o.expiresAt <= now) return false;
      if (
        filters?.oraclePublicKey &&
        o.oraclePublicKey.toLowerCase() !==
          filters.oraclePublicKey.toLowerCase()
      ) {
        return false;
      }
      if (filters?.takerSide && o.takerSide !== filters.takerSide) {
        return false;
      }
      if (filters?.mode && o.mode !== filters.mode) {
        return false;
      }
      return true;
    });
    records.sort((a, b) => b.createdAt - a.createdAt);
    return records.map((r) => this.enrichOffer(r));
  }

  async cancelOffer(offerId: string, cancelToken: string): Promise<void> {
    const record = this.store.getOffer(offerId);
    if (!record) {
      throw new Error(`Offer not found: ${offerId}`);
    }
    if (record.status !== 'open') {
      throw new Error(`Offer ${offerId} is not open (${record.status}).`);
    }
    const expected = Buffer.from(record.cancelToken, 'utf8');
    const provided = Buffer.from(cancelToken || '', 'utf8');
    if (
      expected.length !== provided.length ||
      !crypto.timingSafeEqual(expected, provided)
    ) {
      throw new Error('Invalid cancel token.');
    }
    await this.store.saveOffer({ ...record, status: 'cancelled' });
    this.onEvent?.({ type: 'offer_cancelled', offerId });
  }

  async takeOffer(
    offerId: string,
    req: TakeOfferRequest,
  ): Promise<MatchedContract> {
    if (this.matchingLocks.has(offerId)) {
      throw new Error(`Offer ${offerId} is currently being matched.`);
    }
    this.matchingLocks.add(offerId);
    try {
      const record = this.store.getOffer(offerId);
      if (!record) {
        throw new Error(`Offer not found: ${offerId}`);
      }
      if (record.status !== 'open') {
        throw new Error(`Offer ${offerId} is already ${record.status}.`);
      }
      if (record.expiresAt <= Date.now()) {
        await this.store.saveOffer({ ...record, status: 'expired' });
        throw new Error(`Offer ${offerId} has expired.`);
      }

      const takerAddress = validateCashAddress(req.takerAddress);
      const takerPubkey = validateCompressedPubkey(
        req.takerMutualRedeemPublicKey,
      );
      const entry = this.resolveOracle(record.oraclePublicKey);

      const tick =
        this.oracleService.getCachedTick(entry.publicKey) ??
        (await this.oracleService.getOrFetchLatestTick(entry.publicKey));

      const economy = computeContractEconomyFromCollateral({
        startPrice: tick.priceValue,
        mode: record.mode,
        side: record.makerSide,
        collateralBch: record.collateralBch,
        lowLiquidationPriceMultiplier: record.lowLiquidationPriceMultiplier,
        highLiquidationPriceMultiplier: record.highLiquidationPriceMultiplier,
        minimumNominalUnits: entry.minimumNominalUnits,
        maximumNominalUnits: entry.maximumNominalUnits,
      });

      const shortIsMaker = record.makerSide === 'short';
      const shortPayoutAddress = shortIsMaker
        ? record.makerAddress
        : takerAddress;
      const longPayoutAddress = shortIsMaker
        ? takerAddress
        : record.makerAddress;
      const shortMutualRedeemPublicKey = shortIsMaker
        ? record.makerMutualRedeemPublicKey
        : takerPubkey;
      const longMutualRedeemPublicKey = shortIsMaker
        ? takerPubkey
        : record.makerMutualRedeemPublicKey;

      const maturityTimestamp = BigInt(
        tick.messageTimestamp + record.durationInSeconds,
      );

      const contract = await this.anyhedgeService.compileP2PContract({
        offerId: record.id,
        oraclePublicKey: entry.publicKey,
        unitCode: entry.unitCode,
        mode: record.mode,
        makerSide: record.makerSide,
        takerSide: record.takerSide,
        shortPayoutAddress,
        longPayoutAddress,
        shortMutualRedeemPublicKey,
        longMutualRedeemPublicKey,
        enableMutualRedemption: record.enableMutualRedemption,
        nominalUnits: economy.nominalUnits,
        startingOracleMessage: tick.rawMessageHex,
        startingOracleSignature: tick.signatureHex,
        startPrice: tick.priceValue,
        attestationScaling: entry.attestationScaling,
        maturityTimestamp,
        lowLiquidationPriceMultiplier: record.lowLiquidationPriceMultiplier,
        highLiquidationPriceMultiplier: record.highLiquidationPriceMultiplier,
        makerPremiumBps: record.makerPremiumBps,
        bchUsdPrice: this.oracleService.getBchUsdHumanPrice(),
      });

      await this.store.saveOffer({
        ...record,
        status: 'matched',
        matchedContractAddress: contract.contractAddress,
      });
      await this.store.saveContract(contract);
      this.onEvent?.({
        type: 'offer_matched',
        offerId: record.id,
        contract,
      });
      return contract;
    } finally {
      this.matchingLocks.delete(offerId);
    }
  }

  listContracts(): MatchedContract[] {
    return this.store
      .getContracts()
      .sort((a, b) => b.createdAt - a.createdAt);
  }

  getContract(contractAddress: string): MatchedContract | undefined {
    return this.store.getContract(contractAddress.trim());
  }

  async registerFunding(
    contractAddress: string,
    req: RegisterFundingRequest,
  ): Promise<MatchedContract> {
    const contract = this.store.getContract(contractAddress.trim());
    if (!contract) {
      throw new Error(`Contract not found: ${contractAddress}`);
    }
    if (!/^[0-9a-fA-F]{64}$/.test(req.fundingTxId.trim())) {
      throw new Error('fundingTxId must be a 64-character hex transaction ID.');
    }
    if (!Number.isInteger(req.fundingOutputIndex) || req.fundingOutputIndex < 0) {
      throw new Error('fundingOutputIndex must be a non-negative integer.');
    }
    if (!/^\d+$/.test(req.fundingSatoshis.trim())) {
      throw new Error('fundingSatoshis must be an integer string.');
    }

    const updated: MatchedContract = {
      ...contract,
      status: 'funded',
      fundingTxId: req.fundingTxId.trim().toLowerCase(),
      fundingOutputIndex: req.fundingOutputIndex,
      fundingSatoshis: req.fundingSatoshis.trim(),
    };
    await this.store.saveContract(updated);
    this.onEvent?.({ type: 'contract_updated', contract: updated });
    return updated;
  }
}
