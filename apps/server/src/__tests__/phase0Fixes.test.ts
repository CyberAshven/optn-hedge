import http from 'node:http';
import {
  binToHex,
  CashAddressType,
  encodeCashAddress,
  encodePrivateKeyWif,
  hash160,
  secp256k1,
  sha256,
  utf8ToBin,
} from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import {
  OPTN_HEDGE_FEE_CONFIG,
  ORACLE_CATALOG,
  ORACLE_ENDING_SAFETY_MARGIN_SECONDS,
  getLatestSafeMaturityTimestamp,
  isOracleOpenForNewContracts,
  type CreateOfferRequest,
  type OracleCatalogEntry,
} from '@optn-hedge/shared';
import { afterEach, describe, expect, it } from 'vitest';
import { AnyHedgeService } from '../services/anyhedgeService.js';
import { OracleService } from '../services/oracleService.js';
import {
  MAX_START_TICK_AGE_PERIODS,
  OrderbookService,
  offerCancelMessage,
} from '../services/orderbookService.js';
import { StateStore } from '../store.js';

const TEST_FEE_CONFIG = {
  ...OPTN_HEDGE_FEE_CONFIG,
  recipients: [
    {
      id: 'CyberAshven',
      address: 'bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue',
    },
  ],
};

function identity(seedByte: number) {
  const priv = new Uint8Array(32).fill(seedByte);
  const pub = secp256k1.derivePublicKeyCompressed(priv);
  if (typeof pub === 'string') throw new Error(pub);
  const addr = encodeCashAddress({
    prefix: 'bitcoincash',
    type: CashAddressType.p2pkh,
    payload: hash160(pub),
  });
  if (typeof addr === 'string') throw new Error(addr);
  return {
    priv,
    wif: encodePrivateKeyWif(priv, 'mainnet'),
    publicKeyHex: binToHex(pub),
    address: addr.address,
  };
}

const ORACLE = identity(7);
const MAKER = identity(11);
const TAKER = identity(22);
const START_TS = 1_760_000_000;
const PERIOD_S = ORACLE_CATALOG[0].attestationPeriodMs / 1000;

async function signedTick(ts: number, seq: number, price: number) {
  const msg = await OracleData.createPriceMessage(ts, seq, seq, price);
  const sig = await OracleData.signMessage(msg, ORACLE.wif);
  return {
    publicKey: ORACLE.publicKeyHex,
    unitCode: 'USD',
    unitName: 'US Dollar',
    pairLabel: 'BCH / USD',
    attestationScaling: 100,
    messageTimestamp: ts,
    messageSequence: seq,
    priceSequence: seq,
    priceValue: price,
    humanPrice: price / 100,
    rawMessageHex: binToHex(msg),
    signatureHex: binToHex(sig),
    fetchedAtMs: Date.now(),
  };
}

async function setup(opts: {
  nowSeconds: number;
  endingTimestamp?: number;
}) {
  const entry: OracleCatalogEntry = {
    ...ORACLE_CATALOG[0],
    publicKey: ORACLE.publicKeyHex,
    endingTimestamp: opts.endingTimestamp ?? ORACLE_CATALOG[0].endingTimestamp,
  };
  const store = new StateStore(':memory:');
  await store.init();
  const oracleService = new OracleService({ primaryUrl: null, fallbackUrl: null });
  oracleService.seedTick(await signedTick(START_TS, 100, 40_000));
  const orderbook = new OrderbookService({
    store,
    oracleService,
    anyhedgeService: new AnyHedgeService(TEST_FEE_CONFIG),
    feeConfig: TEST_FEE_CONFIG,
    oracleCatalog: [entry],
    now: () => opts.nowSeconds * 1000,
  });
  return { orderbook, oracleService, entry };
}

function hedgeOffer(overrides: Partial<CreateOfferRequest> = {}): CreateOfferRequest {
  return {
    oraclePublicKey: ORACLE.publicKeyHex,
    makerSide: 'short',
    mode: 'hedge',
    makerAddress: MAKER.address,
    makerMutualRedeemPublicKey: MAKER.publicKeyHex,
    collateralBch: 1,
    lowLiquidationPriceMultiplier: 0.75,
    highLiquidationPriceMultiplier: 10,
    durationInSeconds: 86_400,
    expiresInSeconds: 3_600,
    ...overrides,
  };
}

const takeReq = {
  takerAddress: TAKER.address,
  takerMutualRedeemPublicKey: TAKER.publicKeyHex,
};

describe('oracle ending timestamp guard', () => {
  it('shared helpers: open/closed at exactly the boundary (+/-1 s)', () => {
    const entry = { endingTimestamp: 2_000_000_000, minimumDurationInSeconds: 7_200 };
    const lastOpen =
      entry.endingTimestamp - ORACLE_ENDING_SAFETY_MARGIN_SECONDS - entry.minimumDurationInSeconds;
    expect(isOracleOpenForNewContracts(entry, lastOpen)).toBe(true);
    expect(isOracleOpenForNewContracts(entry, lastOpen + 1)).toBe(false);
    expect(getLatestSafeMaturityTimestamp(entry)).toBe(
      entry.endingTimestamp - ORACLE_ENDING_SAFETY_MARGIN_SECONDS,
    );
  });

  it('createOffer: accepts expiry+duration on the last safe second, rejects one second later', async () => {
    const now = START_TS + 30;
    const duration = 86_400;
    const expires = 3_600;
    const ending = now + expires + duration + ORACLE_ENDING_SAFETY_MARGIN_SECONDS;

    const ok = await setup({ nowSeconds: now, endingTimestamp: ending });
    await expect(
      ok.orderbook.createOffer(hedgeOffer({ durationInSeconds: duration, expiresInSeconds: expires })),
    ).resolves.toBeDefined();

    const bad = await setup({ nowSeconds: now, endingTimestamp: ending - 1 });
    await expect(
      bad.orderbook.createOffer(hedgeOffer({ durationInSeconds: duration, expiresInSeconds: expires })),
    ).rejects.toThrow(/oracle stops signing/);
  });

  it('always enables mutual redemption', async () => {
    const { orderbook } = await setup({ nowSeconds: START_TS + 30 });
    const { offer } = await orderbook.createOffer(
      hedgeOffer({ enableMutualRedemption: false }),
    );
    expect(offer.enableMutualRedemption).toBe(true);
  });
});

describe('start price staleness', () => {
  it(`takes an offer at ${MAX_START_TICK_AGE_PERIODS} periods old, refuses one second later`, async () => {
    const maxAge = MAX_START_TICK_AGE_PERIODS * PERIOD_S;

    const fresh = await setup({ nowSeconds: START_TS + maxAge });
    const a = await fresh.orderbook.createOffer(hedgeOffer());
    await expect(fresh.orderbook.takeOffer(a.offer.id, takeReq)).resolves.toMatchObject({
      status: 'awaiting_funding',
    });

    const stale = await setup({ nowSeconds: START_TS + maxAge + 1 });
    const b = await stale.orderbook.createOffer(hedgeOffer());
    await expect(stale.orderbook.takeOffer(b.offer.id, takeReq)).rejects.toThrow(/stale price/);
    expect(stale.orderbook.listOpenOffers()).toHaveLength(1);
  });

  it('enrichOffer returns null estimates instead of an invented price', async () => {
    const { orderbook, oracleService } = await setup({ nowSeconds: START_TS + 30 });
    await orderbook.createOffer(hedgeOffer());
    // Simulate an empty price cache.
    (oracleService as unknown as { cache: Map<string, unknown> }).cache.clear();
    const [offer] = orderbook.listOpenOffers();
    expect(offer.estimatedStartPrice).toBeNull();
    expect(offer.estimatedTakerInputSatoshis).toBeNull();
  });
});

describe('maker premium funding floor', () => {
  it('rejects a premium that leaves the taker funding below dust', async () => {
    const { orderbook } = await setup({ nowSeconds: START_TS + 30 });
    // 1x hedge maker vs ~50x long taker: the long side is ~2% of the short side,
    // so a 5% maker-paid premium exceeds everything the taker would put in.
    const { offer } = await orderbook.createOffer(
      hedgeOffer({ lowLiquidationPriceMultiplier: 0.98, makerPremiumBps: -500 }),
    );
    await expect(orderbook.takeOffer(offer.id, takeReq)).rejects.toThrow(/dust limit/);
  });

  it('accepts the same contract without the premium', async () => {
    const { orderbook } = await setup({ nowSeconds: START_TS + 30 });
    const { offer } = await orderbook.createOffer(
      hedgeOffer({ lowLiquidationPriceMultiplier: 0.98 }),
    );
    await expect(orderbook.takeOffer(offer.id, takeReq)).resolves.toBeDefined();
  });
});

describe('signed offer cancel', () => {
  const digest = (id: string) => sha256.hash(utf8ToBin(offerCancelMessage(id)));

  it('accepts a maker Schnorr signature and a maker ECDSA signature', async () => {
    const { orderbook } = await setup({ nowSeconds: START_TS + 30 });
    const a = await orderbook.createOffer(hedgeOffer());
    const schnorr = secp256k1.signMessageHashSchnorr(MAKER.priv, digest(a.offer.id));
    if (typeof schnorr === 'string') throw new Error(schnorr);
    await orderbook.cancelOffer(a.offer.id, { signature: binToHex(schnorr) });

    const b = await orderbook.createOffer(hedgeOffer());
    const ecdsa = secp256k1.signMessageHashDER(MAKER.priv, digest(b.offer.id));
    if (typeof ecdsa === 'string') throw new Error(ecdsa);
    await orderbook.cancelOffer(b.offer.id, { signature: binToHex(ecdsa) });

    expect(orderbook.listOpenOffers()).toHaveLength(0);
  });

  it('rejects a signature from another key or for another offer', async () => {
    const { orderbook } = await setup({ nowSeconds: START_TS + 30 });
    const a = await orderbook.createOffer(hedgeOffer());
    const b = await orderbook.createOffer(hedgeOffer());

    const wrongKey = secp256k1.signMessageHashSchnorr(TAKER.priv, digest(a.offer.id));
    if (typeof wrongKey === 'string') throw new Error(wrongKey);
    await expect(
      orderbook.cancelOffer(a.offer.id, { signature: binToHex(wrongKey) }),
    ).rejects.toThrow(/Invalid cancel signature/);

    const otherOffer = secp256k1.signMessageHashSchnorr(MAKER.priv, digest(b.offer.id));
    if (typeof otherOffer === 'string') throw new Error(otherOffer);
    await expect(
      orderbook.cancelOffer(a.offer.id, { signature: binToHex(otherOffer) }),
    ).rejects.toThrow(/Invalid cancel signature/);

    expect(orderbook.listOpenOffers()).toHaveLength(2);
  });
});

describe('relay signature verification', () => {
  const servers: http.Server[] = [];
  afterEach(async () => {
    await Promise.all(
      servers.splice(0).map((s) => new Promise<void>((r) => s.close(() => r()))),
    );
  });

  async function relay(body: unknown): Promise<string> {
    const server = http.createServer((_req, res) => {
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify(body));
    });
    servers.push(server);
    await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
    const addr = server.address();
    if (!addr || typeof addr === 'string') throw new Error('bind failed');
    return `http://127.0.0.1:${addr.port}`;
  }

  it('fails over when the primary relay serves a forged signature', async () => {
    const good = await signedTick(START_TS + 60, 101, 41_000);
    const prev = await signedTick(START_TS, 100, 40_000);
    const forged = await signedTick(START_TS + 60, 101, 10_000);
    // Forged price signed by a different key, presented as the oracle's.
    const otherMsg = await OracleData.createPriceMessage(START_TS + 60, 101, 101, 10_000);
    const otherSig = await OracleData.signMessage(otherMsg, MAKER.wif);

    const primaryUrl = await relay({
      oracleMessages: [
        { message: binToHex(otherMsg), publicKey: ORACLE.publicKeyHex, signature: binToHex(otherSig) },
      ],
    });
    const fallbackUrl = await relay({
      oracleMessages: [
        { message: good.rawMessageHex, publicKey: ORACLE.publicKeyHex, signature: good.signatureHex },
        { message: prev.rawMessageHex, publicKey: ORACLE.publicKeyHex, signature: prev.signatureHex },
      ],
    });

    const service = new OracleService({ primaryUrl, fallbackUrl });
    const entry = { ...ORACLE_CATALOG[0], publicKey: ORACLE.publicKeyHex };
    const tick = await service.fetchLatestTick(entry);

    expect(forged.priceValue).toBe(10_000);
    expect(tick?.priceValue).toBe(41_000);
    expect(tick?.previousMessageHex).toBe(prev.rawMessageHex);
    expect(service.getRelayStatus().activeSource).toBe('fallback');
    expect(service.getRelayStatus().lastError).toMatch(/invalid signatures/);
  });

  it('drops a previous message whose priceSequence is not exactly one lower', async () => {
    const latest = await signedTick(START_TS + 120, 102, 41_000);
    const gap = await signedTick(START_TS, 100, 40_000);
    const url = await relay({
      oracleMessages: [
        { message: latest.rawMessageHex, publicKey: ORACLE.publicKeyHex, signature: latest.signatureHex },
        { message: gap.rawMessageHex, publicKey: ORACLE.publicKeyHex, signature: gap.signatureHex },
      ],
    });
    const service = new OracleService({ primaryUrl: null, fallbackUrl: url });
    const tick = await service.fetchLatestTick({ ...ORACLE_CATALOG[0], publicKey: ORACLE.publicKeyHex });
    expect(tick?.priceValue).toBe(41_000);
    expect(tick?.previousMessageHex).toBeUndefined();
  });
});

describe('oracle failover for new contracts: OPTN primary -> OPTN backup -> GP', () => {
  const BACKUP = identity(31);
  const GP = identity(41);

  async function tickFor(id: ReturnType<typeof identity>, ts: number, seq: number, price: number) {
    const msg = await OracleData.createPriceMessage(ts, seq, seq, price);
    const sig = await OracleData.signMessage(msg, id.wif);
    return {
      publicKey: id.publicKeyHex,
      unitCode: 'USD',
      unitName: 'US Dollar',
      pairLabel: 'BCH / USD',
      attestationScaling: 100,
      messageTimestamp: ts,
      messageSequence: seq,
      priceSequence: seq,
      priceValue: price,
      humanPrice: price / 100,
      rawMessageHex: binToHex(msg),
      signatureHex: binToHex(sig),
      fetchedAtMs: Date.now(),
    };
  }

  async function failoverSetup(fresh: { primary: boolean; backup: boolean; gp: boolean }) {
    const now = START_TS + 30;
    const staleTs = now - 10 * PERIOD_S;
    const base = ORACLE_CATALOG[0];
    const catalog: OracleCatalogEntry[] = [
      { ...base, publicKey: ORACLE.publicKeyHex },
      { ...base, publicKey: BACKUP.publicKeyHex },
      { ...base, publicKey: GP.publicKeyHex },
    ];
    const store = new StateStore(':memory:');
    await store.init();
    const oracleService = new OracleService({ primaryUrl: null, fallbackUrl: null, catalog });
    oracleService.seedTick(await tickFor(ORACLE, fresh.primary ? START_TS : staleTs, 100, 40_000));
    oracleService.seedTick(await tickFor(BACKUP, fresh.backup ? START_TS : staleTs, 200, 40_100));
    oracleService.seedTick(await tickFor(GP, fresh.gp ? START_TS : staleTs, 300, 40_200));
    const orderbook = new OrderbookService({
      store,
      oracleService,
      anyhedgeService: new AnyHedgeService(TEST_FEE_CONFIG),
      feeConfig: TEST_FEE_CONFIG,
      oracleCatalog: catalog,
      now: () => now * 1000,
    });
    return orderbook;
  }

  it('uses OPTN primary when healthy', async () => {
    const ob = await failoverSetup({ primary: true, backup: true, gp: true });
    const { offer } = await ob.createOffer(hedgeOffer());
    const c = await ob.takeOffer(offer.id, takeReq);
    expect(c.oraclePublicKey).toBe(ORACLE.publicKeyHex);
  });

  it('falls back to OPTN backup, then GP, for new contracts', async () => {
    const ob1 = await failoverSetup({ primary: false, backup: true, gp: true });
    const o1 = await ob1.createOffer(hedgeOffer());
    expect((await ob1.takeOffer(o1.offer.id, takeReq)).oraclePublicKey).toBe(BACKUP.publicKeyHex);

    const ob2 = await failoverSetup({ primary: false, backup: false, gp: true });
    const o2 = await ob2.createOffer(hedgeOffer());
    expect((await ob2.takeOffer(o2.offer.id, takeReq)).oraclePublicKey).toBe(GP.publicKeyHex);
  });

  it('refuses when no oracle of the unit has a fresh price', async () => {
    const ob = await failoverSetup({ primary: false, backup: false, gp: false });
    const { offer } = await ob.createOffer(hedgeOffer());
    await expect(ob.takeOffer(offer.id, takeReq)).rejects.toThrow(/No USD oracle can open/);
  });
});
