import { AnyHedgeManager, type ContractCreationParameters } from '@generalprotocols/anyhedge';
import {
  ANYHEDGE_DUST_LIMIT,
  buildOptnHedgeFeeOutputs,
  toAnyHedgeContractFees,
  type ContractMode,
  type ContractSide,
  type FeeOutputDto,
  type MatchedContract,
  type OptnHedgeFeeConfig,
  type OraclePriceTick,
  type SettlementEvaluation,
} from '@optn-hedge/shared';

export interface CompileP2PContractParams {
  offerId: string;
  oraclePublicKey: string;
  unitCode: string;
  mode: ContractMode;
  makerSide: ContractSide;
  takerSide: ContractSide;
  shortPayoutAddress: string;
  longPayoutAddress: string;
  shortMutualRedeemPublicKey: string;
  longMutualRedeemPublicKey: string;
  enableMutualRedemption: boolean;
  nominalUnits: number;
  startingOracleMessage: string;
  startingOracleSignature: string;
  startPrice: number;
  attestationScaling: number;
  maturityTimestamp: bigint;
  lowLiquidationPriceMultiplier: number;
  highLiquidationPriceMultiplier: number;
  makerPremiumBps: number;
  bchUsdPrice: number | null;
}

export type ServiceFeeEstimator = (
  params: ContractCreationParameters,
) => Promise<bigint>;

export class AnyHedgeService {
  readonly manager: AnyHedgeManager;
  private readonly feeConfig: OptnHedgeFeeConfig;
  private readonly estimateServiceFee: ServiceFeeEstimator;

  constructor(
    feeConfig: OptnHedgeFeeConfig,
    manager?: AnyHedgeManager,
    estimateServiceFee?: ServiceFeeEstimator,
  ) {
    this.feeConfig = feeConfig;
    this.manager = manager ?? new AnyHedgeManager();
    this.estimateServiceFee =
      estimateServiceFee ??
      ((params) => this.manager.estimateServiceFee(params));
  }

  /**
   * Compiles an AnyHedge v0.12 P2SH32 contract and attaches multi-output OPTN Dev Fees
   * via `anyHedgeManager.addContractFee()`, returning a full MatchedContract record.
   */
  async compileP2PContract(
    params: CompileP2PContractParams,
  ): Promise<MatchedContract> {
    const isSimpleHedge =
      params.mode === 'hedge' || params.highLiquidationPriceMultiplier >= 8;

    const creationParams: ContractCreationParameters = {
      takerSide: params.takerSide,
      makerSide: params.makerSide,
      nominalUnits: params.nominalUnits,
      oraclePublicKey: params.oraclePublicKey,
      startingOracleMessage: params.startingOracleMessage,
      startingOracleSignature: params.startingOracleSignature,
      maturityTimestamp: params.maturityTimestamp,
      lowLiquidationPriceMultiplier: params.lowLiquidationPriceMultiplier,
      highLiquidationPriceMultiplier: params.highLiquidationPriceMultiplier,
      isSimpleHedge: isSimpleHedge ? 1n : 0n,
      shortPayoutAddress: params.shortPayoutAddress,
      longPayoutAddress: params.longPayoutAddress,
      enableMutualRedemption: params.enableMutualRedemption ? 1n : 0n,
      shortMutualRedeemPublicKey: params.shortMutualRedeemPublicKey,
      longMutualRedeemPublicKey: params.longMutualRedeemPublicKey,
    };

    const contractData = await this.manager.createContract(creationParams);

    let exactGpServiceFee: bigint | null = null;
    try {
      exactGpServiceFee = await this.estimateServiceFee(creationParams);
    } catch (error) {
      console.warn(
        'GP Settlement Service Fee estimate unavailable; using configured fallback bps:',
        error instanceof Error ? error.message : String(error),
      );
    }

    const feeOutputsRaw = buildOptnHedgeFeeOutputs({
      contractCollateralSatoshis: contractData.parameters.payoutSats,
      bchUsdPrice: params.bchUsdPrice,
      rotationSeed: `${params.offerId}:${contractData.address}`,
      config: this.feeConfig,
      useEnvOverrides: false,
      totalSatoshis: exactGpServiceFee ?? undefined,
    });

    const contractFees = toAnyHedgeContractFees(feeOutputsRaw);
    for (const fee of contractFees) {
      await this.manager.addContractFee(contractData, fee);
    }

    const totalDevFeeSatoshis = contractData.fees.reduce(
      (sum, f) => sum + f.satoshis,
      0n,
    );

    const devFeeOutputs: FeeOutputDto[] = feeOutputsRaw.map((out, idx) => ({
      id: out.id,
      name: contractData.fees[idx]?.name ?? `Settlement Service Fee (${out.id})`,
      description:
        contractData.fees[idx]?.description ??
        'General Protocols Settlement Service Fee schedule, paid to OPTN.',
      address: out.address,
      satoshis: out.valueSatoshis.toString(),
    }));

    const { shortInputInSatoshis, longInputInSatoshis, minerCostInSatoshis } =
      contractData.metadata;

    // Optional maker premium/discount between peers (positive = taker pays maker).
    const makerCollateral =
      params.makerSide === 'short' ? shortInputInSatoshis : longInputInSatoshis;
    const rawMakerPremium =
      (makerCollateral * BigInt(Math.round(params.makerPremiumBps))) / 10_000n;

    // In AnyHedge funding tx:
    // - Short funds shortInputInSatoshis + dev fees + base miner fees
    // - Long funds longInputInSatoshis + minerCostInSatoshis + ANYHEDGE_DUST_LIMIT (1332n)
    // Peer-to-peer premium shifts between maker and taker when agreed.
    let shortRequired =
      shortInputInSatoshis + totalDevFeeSatoshis + 600n;
    let longRequired =
      longInputInSatoshis + minerCostInSatoshis + ANYHEDGE_DUST_LIMIT + 300n;

    if (params.takerSide === 'short') {
      shortRequired += rawMakerPremium;
      longRequired -= rawMakerPremium;
    } else {
      longRequired += rawMakerPremium;
      shortRequired -= rawMakerPremium;
    }

    return {
      contractAddress: contractData.address,
      offerId: params.offerId,
      oraclePublicKey: params.oraclePublicKey,
      unitCode: params.unitCode,
      mode: params.mode,
      makerSide: params.makerSide,
      takerSide: params.takerSide,
      shortPayoutAddress: params.shortPayoutAddress,
      longPayoutAddress: params.longPayoutAddress,
      shortMutualRedeemPublicKey: params.shortMutualRedeemPublicKey,
      longMutualRedeemPublicKey: params.longMutualRedeemPublicKey,
      enableMutualRedemption: params.enableMutualRedemption,
      isSimpleHedge,
      startTimestamp: contractData.parameters.startTimestamp.toString(),
      maturityTimestamp: contractData.parameters.maturityTimestamp.toString(),
      startPrice: contractData.metadata.startPrice.toString(),
      humanStartPrice: params.startPrice / params.attestationScaling,
      lowLiquidationPrice: contractData.parameters.lowLiquidationPrice.toString(),
      highLiquidationPrice: contractData.parameters.highLiquidationPrice.toString(),
      nominalUnits: contractData.metadata.nominalUnits,
      nominalUnitsXSatsPerBch:
        contractData.parameters.nominalUnitsXSatsPerBch.toString(),
      satsForNominalUnitsAtHighLiquidation:
        contractData.parameters.satsForNominalUnitsAtHighLiquidation.toString(),
      payoutSats: contractData.parameters.payoutSats.toString(),
      shortInputSatoshis: shortInputInSatoshis.toString(),
      longInputSatoshis: longInputInSatoshis.toString(),
      minerCostInSatoshis: minerCostInSatoshis.toString(),
      makerPremiumBps: params.makerPremiumBps,
      makerPremiumSatoshis: rawMakerPremium.toString(),
      shortRequiredFundingSatoshis: shortRequired.toString(),
      longRequiredFundingSatoshis: longRequired.toString(),
      devFeeOutputs,
      totalDevFeeSatoshis: totalDevFeeSatoshis.toString(),
      startingOracleMessage: params.startingOracleMessage,
      startingOracleSignature: params.startingOracleSignature,
      status: 'awaiting_funding',
      createdAt: Date.now(),
    };
  }

  /**
   * Evaluate whether a funded contract has reached maturation or liquidation
   * against a live signed PriceOracle tick using `calculateSettlementOutcome()`.
   */
  async evaluateSettlement(
    contract: MatchedContract,
    tick: OraclePriceTick,
  ): Promise<SettlementEvaluation> {
    const startTs = BigInt(contract.startTimestamp);
    const maturityTs = BigInt(contract.maturityTimestamp);
    const lowLiq = BigInt(contract.lowLiquidationPrice);
    const highLiq = BigInt(contract.highLiquidationPrice);
    const tickTs = BigInt(tick.messageTimestamp);
    const tickPrice = BigInt(tick.priceValue);

    const isMatured = tickTs >= maturityTs;
    const isLiquidated =
      tickTs >= startTs &&
      tickTs < maturityTs &&
      (tickPrice <= lowLiq || tickPrice >= highLiq);

    if (!isMatured && !isLiquidated) {
      return {
        ready: false,
        reason: 'pending',
        checkedAtMs: Date.now(),
        oraclePriceValue: tick.priceValue,
        oracleTimestamp: tick.messageTimestamp,
      };
    }

    const fundingSats = BigInt(
      contract.fundingSatoshis ?? contract.payoutSats,
    );
    const outcome = await this.manager.calculateSettlementOutcome(
      {
        oraclePublicKey: contract.oraclePublicKey,
        lowLiquidationPrice: lowLiq,
        highLiquidationPrice: highLiq,
        startTimestamp: startTs,
        maturityTimestamp: maturityTs,
        nominalUnitsXSatsPerBch: BigInt(contract.nominalUnitsXSatsPerBch),
        satsForNominalUnitsAtHighLiquidation: BigInt(
          contract.satsForNominalUnitsAtHighLiquidation,
        ),
        payoutSats: BigInt(contract.payoutSats),
        shortLockScript: '',
        longLockScript: '',
        shortMutualRedeemPublicKey: contract.shortMutualRedeemPublicKey,
        longMutualRedeemPublicKey: contract.longMutualRedeemPublicKey,
        enableMutualRedemption: contract.enableMutualRedemption ? 1n : 0n,
      },
      fundingSats,
      tickPrice,
    );

    return {
      ready: true,
      reason: isMatured ? 'maturation' : 'liquidation',
      checkedAtMs: Date.now(),
      oraclePriceValue: tick.priceValue,
      oracleTimestamp: tick.messageTimestamp,
      settlementMessageHex: tick.rawMessageHex,
      settlementSignatureHex: tick.signatureHex,
      previousMessageHex: tick.previousMessageHex,
      previousSignatureHex: tick.previousSignatureHex,
      shortPayoutSatoshis: outcome.shortPayoutSatsSafe.toString(),
      longPayoutSatoshis: outcome.longPayoutSatsSafe.toString(),
    };
  }
}
