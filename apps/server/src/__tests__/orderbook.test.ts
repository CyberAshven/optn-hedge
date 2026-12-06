import {
  binToHex,
  encodePrivateKeyWif,
  encodeCashAddress,
  hash160,
  secp256k1,
  CashAddressType,
} from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import {
  OPTN_HEDGE_FEE_CONFIG,
  ORACLE_CATALOG,
  type OracleCatalogEntry,
} from '@optn-hedge/shared';
import { describe, expect, it } from 'vitest';
import { AnyHedgeService } from '../services/anyhedgeService.js';
import { OracleService } from '../services/oracleService.js';
import { OrderbookService } from '../services/orderbookService.js';
import { SettlementWatcher } from '../services/settlementWatcher.js';
import { StateStore } from '../store.js';

const TEST_FEE_CONFIG = {
  ...OPTN_HEDGE_FEE_CONFIG,
  recipients: [
    {
      id: 'CyberAshven',
      address: 'bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue',
    },
    {
      id: 'Lightswarm',
      address: 'bitcoincash:qq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygrg4dtdzf',
    },
    {
      id: 'SayoshiNakamario',
      address: 'DELETE_THIS_SECTION_PUT_ADDRESS_HERE',
    },
  ],
};

function makeTestIdentity(seedByte: number) {
  const priv = new Uint8Array(32).fill(seedByte);
  const pub = secp256k1.derivePublicKeyCompressed(priv);
  if (typeof pub === 'string') throw new Error(pub);
  const pkh = hash160(pub);
  const addrRes = encodeCashAddress({
    prefix: 'bitcoincash',
    type: CashAddressType.p2pkh,
    payload: pkh,
  });
  if (typeof addrRes === 'string') throw new Error(addrRes);
  const wif = encodePrivateKeyWif(priv, 'mainnet');
  return {
    priv,
    wif,
    publicKeyHex: binToHex(pub),
    address: addrRes.address,
  };
}

describe('P2P Orderbook + Real AnyHedge v0.12 Compilation + Multi-Output OPTN Fee', () => {
  it('matches maker & taker, compiles mainnet P2SH32 AnyHedge v0.12 contract, attaches CyberAshven + Lightswarm fees, and checks settlement', async () => {
    const oracleId = makeTestIdentity(7);
    const makerId = makeTestIdentity(11);
    const takerId = makeTestIdentity(22);

    const oracleEntry: OracleCatalogEntry = {
      ...ORACLE_CATALOG[0],
      publicKey: oracleId.publicKeyHex,
    };

    const store = new StateStore(':memory:');
    await store.init();

    const oracleService = new OracleService();
    const startTs = 1760000000;
    const startMsgBin = await OracleData.createPriceMessage(
      startTs,
      100,
      100,
      40_000, // $400.00
    );
    const startSigBin = await OracleData.signMessage(startMsgBin, oracleId.wif);

    oracleService.seedTick({
      publicKey: oracleId.publicKeyHex,
      unitCode: 'USD',
      unitName: 'US Dollar',
      pairLabel: 'BCH / USD',
      attestationScaling: 100,
      messageTimestamp: startTs,
      messageSequence: 100,
      priceSequence: 100,
      priceValue: 40_000,
      humanPrice: 400,
      rawMessageHex: binToHex(startMsgBin),
      signatureHex: binToHex(startSigBin),
      fetchedAtMs: Date.now(),
    });

    const anyhedgeService = new AnyHedgeService(
      TEST_FEE_CONFIG,
      undefined,
      async () => 100_000n,
    );
    const orderbook = new OrderbookService({
      store,
      oracleService,
      anyhedgeService,
      feeConfig: TEST_FEE_CONFIG,
      oracleCatalog: [oracleEntry],
    });
    const watcher = new SettlementWatcher({
      store,
      oracleService,
      anyhedgeService,
    });

    // 1. Maker posts a Hedge offer (1x short, 25% drop protection, 7 days, 1 BCH)
    const { offer, cancelToken } = await orderbook.createOffer({
      oraclePublicKey: oracleId.publicKeyHex,
      makerSide: 'short',
      mode: 'hedge',
      makerAddress: makerId.address,
      makerMutualRedeemPublicKey: makerId.publicKeyHex,
      collateralBch: 1,
      lowLiquidationPriceMultiplier: 0.75,
      highLiquidationPriceMultiplier: 10,
      durationInSeconds: 604_800,
    });

    expect(cancelToken.length).toBeGreaterThan(10);
    expect(orderbook.listOpenOffers()).toHaveLength(1);

    // 2. Taker matches the offer -> compiles REAL AnyHedge v0.12 CashScript contract
    const contract = await orderbook.takeOffer(offer.id, {
      takerAddress: takerId.address,
      takerMutualRedeemPublicKey: takerId.publicKeyHex,
    });

    // Real P2SH32 AnyHedge v0.12 mainnet contract address
    expect(contract.contractAddress).toMatch(/^bitcoincash:p[a-z0-9]+$/);
    expect(contract.shortPayoutAddress).toBe(makerId.address);
    expect(contract.longPayoutAddress).toBe(takerId.address);
    expect(orderbook.listOpenOffers()).toHaveLength(0);

    // 3. Multi-output OPTN Dev Fee attached for CyberAshven & Lightswarm (SayoshiNakamario skipped)
    expect(contract.devFeeOutputs).toHaveLength(2);
    expect(contract.devFeeOutputs.map((f) => f.id)).toEqual([
      'CyberAshven',
      'Lightswarm',
    ]);
    expect(contract.devFeeOutputs[0].address).toBe(
      'bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue',
    );
    expect(contract.devFeeOutputs[1].address).toBe(
      'bitcoincash:qq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygrg4dtdzf',
    );
    expect(BigInt(contract.totalDevFeeSatoshis)).toBeGreaterThan(2664n);

    // 4. Register funding TXID and trigger liquidation evaluation when BCH drops below 300.00
    const funded = await orderbook.registerFunding(contract.contractAddress, {
      fundingTxId: 'a'.repeat(64),
      fundingOutputIndex: 0,
      fundingSatoshis: contract.payoutSats,
    });
    expect(funded.status).toBe('funded');

    const liqTs = startTs + 3600;
    const liqMsgBin = await OracleData.createPriceMessage(
      liqTs,
      101,
      101,
      29_000, // $290.00 <= $300.00 lowLiquidationPrice
    );
    const liqSigBin = await OracleData.signMessage(liqMsgBin, oracleId.wif);
    oracleService.seedTick({
      publicKey: oracleId.publicKeyHex,
      unitCode: 'USD',
      unitName: 'US Dollar',
      pairLabel: 'BCH / USD',
      attestationScaling: 100,
      messageTimestamp: liqTs,
      messageSequence: 101,
      priceSequence: 101,
      priceValue: 29_000,
      humanPrice: 290,
      rawMessageHex: binToHex(liqMsgBin),
      signatureHex: binToHex(liqSigBin),
      previousMessageHex: binToHex(startMsgBin),
      previousSignatureHex: binToHex(startSigBin),
      fetchedAtMs: Date.now(),
    });

    const evaluated = await watcher.checkContract(contract.contractAddress);
    expect(evaluated.status).toBe('settlement_ready');
    expect(evaluated.settlementEvaluation?.ready).toBe(true);
    expect(evaluated.settlementEvaluation?.reason).toBe('liquidation');
    expect(
      BigInt(evaluated.settlementEvaluation?.shortPayoutSatoshis ?? '0'),
    ).toBeGreaterThan(0n);
  });
});
