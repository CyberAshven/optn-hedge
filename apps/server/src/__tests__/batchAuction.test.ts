import fs from 'node:fs';
import path from 'node:path';
import {
  binToBase64,
  binToHex,
  decodePrivateKeyWif,
  encodeTransaction,
  hexToBin,
  secp256k1,
  stringify,
} from '@bitauth/libauth';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import {
  ORACLE_CATALOG,
  cancelSigningDigest,
  cancelSigningMessage,
  fundingInputsSigningDigest,
  lotsToNominalUnits,
  orderSigningDigest,
  orderSigningMessage,
  parseSeriesId,
  premiumSatoshis,
  SATS_PER_BCH,
  buildProofTransaction,
  type EngineBatchInput,
  type EngineBatchResult,
  type OracleCatalogEntry,
  type SubmitOrderRequest,
} from '@optn-hedge/shared';
import { beforeAll, describe, expect, it } from 'vitest';
import { AnyHedgeService } from '../services/anyhedgeService.js';
import { addressToLockingBytecodeHex } from '../services/fundingVerifier.js';
import { BatchAuctionService } from '../services/batchAuctionService.js';
import { FundingSessionService } from '../services/fundingSessionService.js';
import { RustMatchEngine } from '../services/matchEngine.js';
import { OracleService } from '../services/oracleService.js';
import { PriceGuard } from '../services/priceGuard.js';
import { SettlementWatcher } from '../services/settlementWatcher.js';
import { signedMessageHash, verifyDigestSignature } from '../services/signatures.js';
import { StateStore } from '../store.js';
import {
  CapturingNetworkProvider,
  FakeChain,
  REPO_ROOT,
  TEST_FEE_CONFIG,
  buildMatchEngine,
  makeTestIdentity,
  seedMessage,
  signDigestSchnorr,
  signPriceMessage,
  walletSignTransaction,
  type SignedTestMessage,
} from './fixtures.js';

const CRATE = path.join(REPO_ROOT, 'crates', 'optn-match');
let engineBinary = '';

beforeAll(() => {
  engineBinary = buildMatchEngine();
}, 300_000);

describe('signing digests match crates/optn-match byte for byte', () => {
  const vectors = JSON.parse(
    fs.readFileSync(path.join(CRATE, 'tests', 'digest-vectors.json'), 'utf8'),
  ) as {
    orders: Array<{ order: SubmitOrderRequest; messageHex: string; digestHex: string }>;
    cancels: Array<{ orderId: string; messageHex: string; digestHex: string }>;
  };

  it('order digests', () => {
    expect(vectors.orders.length).toBeGreaterThan(0);
    for (const vector of vectors.orders) {
      expect(binToHex(orderSigningMessage(vector.order))).toBe(vector.messageHex);
      expect(binToHex(orderSigningDigest(vector.order))).toBe(vector.digestHex);
    }
  });

  it('cancel digests', () => {
    for (const vector of vectors.cancels) {
      expect(binToHex(cancelSigningMessage(vector.orderId))).toBe(vector.messageHex);
      expect(binToHex(cancelSigningDigest(vector.orderId))).toBe(vector.digestHex);
    }
  });
});

describe('RustMatchEngine bridge', () => {
  it('reproduces every published test vector exactly', async () => {
    const engine = new RustMatchEngine(engineBinary);
    const dir = path.join(CRATE, 'tests', 'vectors');
    const files = fs.readdirSync(dir).filter((f) => f.endsWith('.json'));
    expect(files.length).toBeGreaterThanOrEqual(6);
    for (const file of files) {
      const vector = JSON.parse(fs.readFileSync(path.join(dir, file), 'utf8')) as {
        input: EngineBatchInput;
        expected: EngineBatchResult;
      };
      expect(await engine.clear(vector.input), file).toEqual(vector.expected);
    }
  });

  it('surfaces engine errors', async () => {
    const engine = new RustMatchEngine(engineBinary);
    await expect(
      engine.clear({
        seriesId: 'USD-HEDGE-7D',
        openOracleSequence: 5,
        clearingOracleSequence: 7,
        clearingOracleTimestamp: 1,
        clearingOracleMessageHex: '00',
        previousClearingPremiumBps: null,
        orders: [],
        cancels: [],
      }),
    ).rejects.toThrow(/rejected the batch/);
  });
});

describe('verifyDigestSignature', () => {
  const trader = makeTestIdentity(31);
  const other = makeTestIdentity(32);
  const digest = cancelSigningDigest('ord-1');
  const key = decodePrivateKeyWif(trader.wif);
  if (typeof key === 'string') throw new Error(key);

  it('accepts Schnorr, DER and base64 signed-message signatures by the right key only', () => {
    const schnorr = signDigestSchnorr(digest, trader.wif);
    expect(verifyDigestSignature(digest, trader.publicKeyHex, schnorr)).toBe(true);
    expect(verifyDigestSignature(digest, other.publicKeyHex, schnorr)).toBe(false);
    expect(verifyDigestSignature(cancelSigningDigest('ord-2'), trader.publicKeyHex, schnorr)).toBe(false);

    const der = secp256k1.signMessageHashDER(key.privateKey, digest);
    if (typeof der === 'string') throw new Error(der);
    expect(verifyDigestSignature(digest, trader.publicKeyHex, binToHex(der))).toBe(true);

    const recoverable = secp256k1.signMessageHashRecoverableCompact(
      key.privateKey,
      signedMessageHash(binToHex(digest)),
    );
    if (typeof recoverable === 'string') throw new Error(recoverable);
    const header = Uint8Array.of(27 + 4 + recoverable.recoveryId);
    const base64 = binToBase64(new Uint8Array([...header, ...recoverable.signature]));
    expect(verifyDigestSignature(digest, trader.publicKeyHex, base64)).toBe(true);
    expect(verifyDigestSignature(digest, other.publicKeyHex, base64)).toBe(false);
    expect(verifyDigestSignature(digest, trader.publicKeyHex, 'not a signature')).toBe(false);
  });
});

const START_TS = 1_760_000_000;
const SERIES = 'USD-HEDGE-7D';

async function createAuctionFixture(
  options: { maxPriceMoveBps?: number; priceGuard?: PriceGuard; maxOrderLots?: number } = {},
) {
  const oracle = makeTestIdentity(7);
  const short = makeTestIdentity(11);
  const long = makeTestIdentity(22);
  const entry: OracleCatalogEntry = { ...ORACLE_CATALOG[0], publicKey: oracle.publicKeyHex };
  let clockMs = (START_TS + 30) * 1000;
  const now = () => clockMs;

  const store = new StateStore(':memory:');
  await store.init();
  const oracleService = new OracleService({ primaryUrl: null, fallbackUrl: null });
  const start = await signPriceMessage(oracle.wif, START_TS, 100, 40_000);
  seedMessage(oracleService, oracle.publicKeyHex, start);
  const chain = new FakeChain();
  const anyhedgeService = new AnyHedgeService(
    TEST_FEE_CONFIG,
    new AnyHedgeManager({ networkProvider: new CapturingNetworkProvider() as never }),
  );
  const auction = new BatchAuctionService({
    store,
    oracleService,
    anyhedgeService,
    engine: new RustMatchEngine(engineBinary),
    chain,
    network: 'mainnet',
    oracleCatalog: [entry],
    priceGuard: options.priceGuard,
    maxOrderLots: options.maxOrderLots,
    now,
  });
  const watcher = new SettlementWatcher({ store, oracleService, anyhedgeService, chain, now });
  const sessions = new FundingSessionService({
    store,
    chain,
    oracleService,
    settlementWatcher: watcher,
    network: 'mainnet',
    maxPriceMoveBps: options.maxPriceMoveBps,
    onVoided: (contract, sides) => auction.handleVoidedContract(contract, sides),
    now,
  });

  let counter = 0;
  const order = (
    identity: ReturnType<typeof makeTestIdentity>,
    side: 'short' | 'long',
    lots: number,
    limitPremiumBps: number,
    fundingOutpoints: string[],
  ): SubmitOrderRequest => {
    counter += 1;
    const terms = {
      id: `ord-${counter}`,
      seriesId: SERIES,
      side,
      lots,
      limitPremiumBps,
      traderPubkey: identity.publicKeyHex,
      fundingOutpoints,
    };
    return { ...terms, signature: signDigestSchnorr(orderSigningDigest(terms), identity.wif) };
  };

  return {
    oracle,
    short,
    long,
    entry,
    store,
    oracleService,
    chain,
    auction,
    sessions,
    start,
    order,
    setClock: (ms: number) => {
      clockMs = ms;
    },
  };
}

type AuctionFixture = Awaited<ReturnType<typeof createAuctionFixture>>;

async function publishNext(fx: AuctionFixture, previous: SignedTestMessage, price = 40_000) {
  const next = await signPriceMessage(
    fx.oracle.wif,
    previous.timestamp + 60,
    previous.sequence + 1,
    price,
  );
  seedMessage(fx.oracleService, fx.oracle.publicKeyHex, next, previous);
  return next;
}

/** Two crossing 10-lot orders, one batch, one contract. */
async function matchOneContract(fx: AuctionFixture) {
  const shortCoins = fx.chain.fund(fx.short.address, [100_000_000n], 1);
  const longCoins = fx.chain.fund(fx.long.address, [100_000_000n], 2);
  const shortOrder = await fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, shortCoins));
  const longOrder = await fx.auction.submitOrder(fx.order(fx.long, 'long', 10, 10, longCoins));
  const clearing = await publishNext(fx, fx.start);
  const [batch] = await fx.auction.runDueBatches();
  const contract = fx.store.getContract(batch.contractAddresses[0])!;
  return { shortOrder, longOrder, clearing, batch, contract, shortCoins, longCoins };
}

describe('BatchAuctionService', () => {
  it('clears one batch per oracle tick and compiles a contract per fill', async () => {
    const fx = await createAuctionFixture();
    const { batch, contract, clearing } = await matchOneContract(fx);

    expect(batch.id).toBe(`${SERIES}:101`);
    expect(batch.result.clearingPremiumBps).toBe(10);
    expect(batch.result.matchedLots).toBe(10);
    expect(batch.result.fills).toHaveLength(1);
    expect(batch.failedFills).toEqual([]);
    expect(batch.input.clearingOracleMessageHex).toBe(clearing.messageHex);

    expect(contract.startingOracleMessage).toBe(clearing.messageHex);
    expect(contract.maturityTimestamp).toBe(String(clearing.timestamp + 604_800));
    expect(contract.premiumBps).toBe(10);
    expect(contract.shortPayoutAddress).toBe(fx.short.address);
    expect(contract.longPayoutAddress).toBe(fx.long.address);
    const nominal = BigInt(lotsToNominalUnits(10, 100)) * SATS_PER_BCH;
    expect(contract.makerPremiumSatoshis).toBe(premiumSatoshis(nominal, 40_000n, 10).toString());
    expect(fx.store.getOrders().map((o) => o.status)).toEqual(['filled', 'filled']);

    // Anyone can re-run the published transcript and get the same result.
    expect(await new RustMatchEngine(engineBinary).clear(batch.input)).toEqual(batch.result);
  });

  it('puts an order received exactly at the clearing tick into the next batch', async () => {
    const fx = await createAuctionFixture();
    const coins = [
      fx.chain.fund(fx.short.address, [100_000_000n], 1),
      fx.chain.fund(fx.long.address, [100_000_000n], 2),
      fx.chain.fund(fx.long.address, [100_000_000n], 3),
    ];
    await fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, coins[0]));
    fx.setClock((START_TS + 60) * 1000 - 1);
    const early = await fx.auction.submitOrder(fx.order(fx.long, 'long', 4, 10, coins[1]));
    fx.setClock((START_TS + 60) * 1000);
    const late = await fx.auction.submitOrder(fx.order(fx.long, 'long', 6, 10, coins[2]));

    const tick101 = await publishNext(fx, fx.start);
    const [first] = await fx.auction.runDueBatches();
    expect(first.input.orders.map((o) => o.id)).toEqual(['ord-1', early.id]);
    expect(first.result.matchedLots).toBe(4);

    await publishNext(fx, tick101);
    const [second] = await fx.auction.runDueBatches();
    expect(second.input.orders.map((o) => o.id)).toEqual(['ord-1', late.id]);
    expect(second.result.matchedLots).toBe(6);
    expect(fx.store.getOrder('ord-1')?.status).toBe('filled');
  });

  it('clears no batch on a price Chainlink contradicts, and clears on the next one that agrees', async () => {
    const priceGuard = new PriceGuard({
      fetchReference: async () => ({ price: 400, updatedAtMs: Date.now() }),
      maxDeviationBps: 200,
    });
    await priceGuard.refresh();
    const fx = await createAuctionFixture({ priceGuard });
    const shortCoins = fx.chain.fund(fx.short.address, [100_000_000n], 1);
    const longCoins = fx.chain.fund(fx.long.address, [100_000_000n], 2);
    await fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, shortCoins));
    await fx.auction.submitOrder(fx.order(fx.long, 'long', 10, 10, longCoins));
    const wrong = await publishNext(fx, fx.start, 40_801);
    expect(await fx.auction.runDueBatches()).toEqual([]);
    expect(fx.store.getOrders().map((o) => o.status)).toEqual(['open', 'open']);
    await publishNext(fx, wrong, 40_800);
    const [batch] = await fx.auction.runDueBatches();
    expect(batch.result.matchedLots).toBe(10);
  });

  it('keeps no record of windows in which nothing crosses, and matches the order that does', async () => {
    const fx = await createAuctionFixture();
    const coins = [
      fx.chain.fund(fx.short.address, [100_000_000n], 1),
      fx.chain.fund(fx.long.address, [100_000_000n], 2),
      fx.chain.fund(fx.short.address, [100_000_000n], 3),
    ];
    await fx.auction.submitOrder(fx.order(fx.short, 'short', 1, -25, coins[0]));
    await fx.auction.submitOrder(fx.order(fx.long, 'long', 1, 25, coins[1]));
    let tick = fx.start;
    for (let i = 0; i < 3; i += 1) tick = await publishNext(fx, tick);
    expect(await fx.auction.runDueBatches()).toEqual([]);
    expect(fx.store.getBatches()).toEqual([]);
    expect(fx.store.getSeriesState(SERIES)?.openOracleSequence).toBe(103);

    fx.setClock(tick.timestamp * 1000 + 1);
    const crossing = await fx.auction.submitOrder(fx.order(fx.short, 'short', 1, 25, coins[2]));
    await publishNext(fx, tick);
    const [batch] = await fx.auction.runDueBatches();
    expect(batch.id).toBe(`${SERIES}:104`);
    expect(batch.input.openOracleSequence).toBe(103);
    expect(batch.result.fills.map((f) => f.shortOrderId)).toEqual([crossing.id]);
  });

  it('after an outage clears at a price up to 300 seconds old, not at one of 301', async () => {
    const fx = await createAuctionFixture();
    const shortCoins = fx.chain.fund(fx.short.address, [100_000_000n], 1);
    const longCoins = fx.chain.fund(fx.long.address, [100_000_000n], 2);
    await fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, shortCoins));
    await fx.auction.submitOrder(fx.order(fx.long, 'long', 10, 10, longCoins));
    let tick = fx.start;
    for (let i = 0; i < 60; i += 1) tick = await publishNext(fx, tick);
    // Messages 101 to 160, a minute apart: 155 is 301 seconds old, 156 is 241.
    fx.setClock((START_TS + 55 * 60 + 301) * 1000);
    const [batch] = await fx.auction.runDueBatches();
    expect(batch.id).toBe(`${SERIES}:156`);
    expect(batch.input.openOracleSequence).toBe(155);

    const exact = await createAuctionFixture();
    await exact.auction.submitOrder(
      exact.order(exact.short, 'short', 10, 20, exact.chain.fund(exact.short.address, [100_000_000n], 1)),
    );
    await exact.auction.submitOrder(
      exact.order(exact.long, 'long', 10, 10, exact.chain.fund(exact.long.address, [100_000_000n], 2)),
    );
    const first = await publishNext(exact, exact.start);
    exact.setClock((first.timestamp + 300) * 1000);
    expect((await exact.auction.runDueBatches()).map((b) => b.id)).toEqual([`${SERIES}:101`]);
  });

  it('caps the order size at the configured maximum', async () => {
    const fx = await createAuctionFixture({ maxOrderLots: 10 });
    const coins = fx.chain.fund(fx.short.address, [500_000_000n], 1);
    await expect(fx.auction.submitOrder(fx.order(fx.short, 'short', 11, 20, coins))).rejects.toThrow(
      'lots must be an integer from 1 to 10.',
    );
    await expect(fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, coins))).resolves.toMatchObject({
      status: 'open',
    });
  });

  it('requires funds of at least the computed amount: exact passes, 1 sat less fails', async () => {
    const fx = await createAuctionFixture();
    const spec = parseSeriesId(SERIES);
    const required = fx.auction.requiredFundsSatoshis(spec, fx.entry, 'short', 10, 20, 40_000n);
    const short = fx.chain.fund(fx.short.address, [required - 1n], 1);
    await expect(
      fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, short)),
    ).rejects.toThrow(/sats are needed/);
    const exact = fx.chain.fund(fx.short.address, [required], 2);
    await expect(
      fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, exact)),
    ).resolves.toMatchObject({ status: 'open' });
  });

  it('rejects reused, foreign and unsigned funding coins', async () => {
    const fx = await createAuctionFixture();
    const coins = fx.chain.fund(fx.short.address, [100_000_000n], 1);
    await fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, coins));
    await expect(
      fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, coins)),
    ).rejects.toThrow(/already reserved/);

    const longsCoins = fx.chain.fund(fx.long.address, [100_000_000n], 2);
    await expect(
      fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, longsCoins)),
    ).rejects.toThrow(/not locked to traderPubkey/);

    const forged = { ...fx.order(fx.long, 'long', 10, 10, longsCoins), lots: 11 };
    await expect(fx.auction.submitOrder(forged)).rejects.toThrow(/signature does not verify/);
  });

  it('accepts a WizardConnect proof order backed by coins on two wallet keys', async () => {
    const fx = await createAuctionFixture();
    const hdKey = makeTestIdentity(12);
    const own = fx.chain.fund(fx.short.address, [20_000_000n], 1);
    const other = fx.chain.fund(hdKey.address, [80_000_000n], 2);
    const outpoints = [...own, ...other];
    const terms = {
      id: 'ord-proof',
      seriesId: SERIES,
      side: 'short' as const,
      lots: 10,
      limitPremiumBps: 20,
      traderPubkey: fx.short.publicKeyHex,
      fundingOutpoints: outpoints,
    };
    const proofFor = (coinOutpoints: string[]) => {
      const template = buildProofTransaction({
        coins: coinOutpoints.map((o, index) => {
          const [txid, vout] = o.split(':');
          const address = index === 0 ? fx.short.address : hdKey.address;
          return {
            txid,
            vout: Number(vout),
            satoshis: index === 0 ? 20_000_000n : 80_000_000n,
            lockingBytecode: hexToBin(addressToLockingBytecodeHex(address)),
          };
        }),
        digest: orderSigningDigest(terms),
        changeLockingBytecode: hexToBin(addressToLockingBytecodeHex(fx.short.address)),
      });
      let hex = binToHex(encodeTransaction(template.transaction));
      for (const signer of [fx.short, hdKey]) {
        hex = walletSignTransaction(
          stringify({ transaction: hex, sourceOutputs: template.sourceOutputs }),
          signer.wif,
        );
      }
      return `proof:${hex}`;
    };

    // A plain signature cannot vouch for coins on another key.
    await expect(
      fx.auction.submitOrder({ ...terms, signature: signDigestSchnorr(orderSigningDigest(terms), fx.short.wif) }),
    ).rejects.toThrow(/not locked to traderPubkey/);
    // The proof must spend exactly the order's coins.
    await expect(
      fx.auction.submitOrder({ ...terms, signature: proofFor(own) }),
    ).rejects.toThrow(/exactly the order fundingOutpoints/);
    await expect(
      fx.auction.submitOrder({ ...terms, signature: proofFor(outpoints) }),
    ).resolves.toMatchObject({ status: 'open', fundingOutpoints: outpoints });

    // Regression (found on chipnet): the engine must take proof signatures as opaque tokens.
    const longCoins = fx.chain.fund(fx.long.address, [100_000_000n], 3);
    await fx.auction.submitOrder(fx.order(fx.long, 'long', 10, 10, longCoins));
    await publishNext(fx, fx.start);
    const [batch] = await fx.auction.runDueBatches();
    expect(batch.result.rejected).toEqual([]);
    expect(batch.result.matchedLots).toBe(10);
  });

  it('cancels only with the trader key', async () => {
    const fx = await createAuctionFixture();
    const coins = fx.chain.fund(fx.short.address, [100_000_000n], 1);
    const order = await fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, coins));
    await expect(
      fx.auction.cancelOrder(order.id, signDigestSchnorr(cancelSigningDigest(order.id), fx.long.wif)),
    ).rejects.toThrow(/does not verify/);
    const cancelled = await fx.auction.cancelOrder(
      order.id,
      signDigestSchnorr(cancelSigningDigest(order.id), fx.short.wif),
    );
    expect(cancelled.status).toBe('cancelled');
    expect(fx.auction.listSeries().find((s) => s.id === SERIES)?.shortLevels).toEqual([]);
  });

  it('suspends a key at 3 defaults with fewer completions, not at 2', async () => {
    const fx = await createAuctionFixture();
    fx.store.recordFundingOutcome(fx.short.publicKeyHex, 'default');
    fx.store.recordFundingOutcome(fx.short.publicKeyHex, 'default');
    const first = fx.chain.fund(fx.short.address, [100_000_000n], 1);
    await expect(
      fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, first)),
    ).resolves.toMatchObject({ status: 'open' });
    fx.store.recordFundingOutcome(fx.short.publicKeyHex, 'default');
    const second = fx.chain.fund(fx.short.address, [100_000_000n], 2);
    await expect(
      fx.auction.submitOrder(fx.order(fx.short, 'short', 10, 20, second)),
    ).rejects.toThrow(/suspended/);
  });
});

async function submitInputs(
  fx: AuctionFixture,
  address: string,
  side: 'short' | 'long',
  outpoints: string[],
) {
  const identity = side === 'short' ? fx.short : fx.long;
  const digest = fundingInputsSigningDigest({
    contractAddress: address,
    side,
    outpoints,
    changeAddress: identity.address,
  });
  return fx.sessions.submitInputs(address, {
    side,
    outpoints,
    changeAddress: identity.address,
    signature: signDigestSchnorr(digest, identity.wif),
  });
}

describe('FundingSessionService', () => {
  it('funds a matched contract in one tx signed by both wallets via WalletConnect requests', async () => {
    const fx = await createAuctionFixture();
    const { contract, shortCoins, longCoins } = await matchOneContract(fx);
    const address = contract.contractAddress;

    await expect(
      fx.sessions.submitInputs(address, {
        side: 'short',
        outpoints: shortCoins,
        changeAddress: fx.short.address,
        signature: signDigestSchnorr(
          fundingInputsSigningDigest({
            contractAddress: address,
            side: 'short',
            outpoints: shortCoins,
            changeAddress: fx.short.address,
          }),
          fx.long.wif,
        ),
      }),
    ).rejects.toThrow(/does not verify/);

    await submitInputs(fx, address, 'short', shortCoins);
    const ready = await submitInputs(fx, address, 'long', longCoins);
    expect(ready.fundingSession?.status).toBe('collecting_signatures');
    const requests = ready.fundingSession!.walletConnectRequests!;

    const afterShort = await fx.sessions.submitSignature(address, {
      side: 'short',
      signedTransactionHex: walletSignTransaction(requests.short, fx.short.wif),
    });
    expect(afterShort.status).toBe('awaiting_funding');
    expect(fx.chain.broadcasts).toHaveLength(0);

    const funded = await fx.sessions.submitSignature(address, {
      side: 'long',
      signedTransactionHex: walletSignTransaction(requests.long, fx.long.wif),
    });
    expect(fx.chain.broadcasts).toHaveLength(1);
    expect(funded.status).toBe('funded');
    expect(funded.fundingSession?.status).toBe('broadcast');
    expect(funded.fundingTxId).toBe(funded.fundingSession?.fundingTxId);
    expect(fx.store.getReputation(fx.short.publicKeyHex).fundingsCompleted).toBe(1);
    expect(fx.store.getReputation(fx.long.publicKeyHex).fundingsCompleted).toBe(1);
  });

  it('voids at the inputs deadline + 1 ms, re-queues the honest side and cancels the defaulter', async () => {
    const fx = await createAuctionFixture();
    const { contract, shortCoins } = await matchOneContract(fx);
    await submitInputs(fx, contract.contractAddress, 'short', shortCoins);
    const deadline = fx.store.getContract(contract.contractAddress)!.fundingSession!.inputsDeadlineMs;

    fx.setClock(deadline);
    expect(await fx.sessions.expireSessions()).toBe(0);
    fx.setClock(deadline + 1);
    expect(await fx.sessions.expireSessions()).toBe(1);

    const voided = fx.store.getContract(contract.contractAddress)!;
    expect(voided.status).toBe('voided');
    expect(voided.fundingSession?.defaultedSide).toBe('long');
    expect(fx.store.getOrder(contract.shortOrderId!)).toMatchObject({
      status: 'open',
      remainingLots: 10,
      filledLots: 0,
      contractAddresses: [],
    });
    expect(fx.store.getOrder(contract.longOrderId!)).toMatchObject({
      status: 'cancelled',
      rejectReason: 'fundingDefault',
    });
    expect(fx.store.getReputation(fx.long.publicKeyHex).fundingDefaults).toBe(1);
    expect(fx.store.getReputation(fx.short.publicKeyHex).fundingDefaults).toBe(0);
  });

  for (const [moveBps, expected] of [
    [100, 'funded'],
    [101, 'voided'],
  ] as const) {
    it(`with a 100 bps limit, a ${moveBps} bps price move ends ${expected}`, async () => {
      const fx = await createAuctionFixture({ maxPriceMoveBps: 100 });
      const { contract, shortCoins, longCoins, clearing } = await matchOneContract(fx);
      const address = contract.contractAddress;
      await submitInputs(fx, address, 'short', shortCoins);
      const ready = await submitInputs(fx, address, 'long', longCoins);
      await publishNext(fx, clearing, 40_000 + (40_000 * moveBps) / 10_000);
      const requests = ready.fundingSession!.walletConnectRequests!;
      await fx.sessions.submitSignature(address, {
        side: 'short',
        signedTransactionHex: walletSignTransaction(requests.short, fx.short.wif),
      });
      const result = await fx.sessions.submitSignature(address, {
        side: 'long',
        signedTransactionHex: walletSignTransaction(requests.long, fx.long.wif),
      });
      expect(result.status).toBe(expected);
      expect(fx.chain.broadcasts).toHaveLength(expected === 'funded' ? 1 : 0);
    });
  }
});
