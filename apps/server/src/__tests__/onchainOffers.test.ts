import {
  SigningSerializationFlag,
  binToHex,
  decodePrivateKeyWif,
  decodeTransaction,
  encodeTransaction,
  generateSigningSerializationBCH,
  hash256,
  hexToBin,
  secp256k1,
  type Input,
  type Output,
} from '@bitauth/libauth';
import { AnyHedgeManager } from '@generalprotocols/anyhedge';
import {
  ORACLE_CATALOG,
  SIGNATURE_PLACEHOLDER,
  addressToLocking,
  checkPreparedCancel,
  checkPreparedOffer,
  checkPreparedTake,
  decodeOfferSpend,
  parseStartMessage,
  hedgeAmounts,
  type OnchainOffer,
  type OracleCatalogEntry,
  type PlainCoin,
  type PrepareOfferRequest,
} from '@optn-hedge/shared';
import { beforeAll, describe, expect, it } from 'vitest';
import { AnyHedgeService } from '../services/anyhedgeService.js';
import { verifyTransaction } from '../services/bchVm.js';
import { RustMatchEngine } from '../services/matchEngine.js';
import { OnchainOfferService } from '../services/onchainOfferService.js';
import { OracleService } from '../services/oracleService.js';
import { PriceGuard } from '../services/priceGuard.js';
import { StateStore } from '../store.js';
import {
  CapturingNetworkProvider,
  FakeChain,
  TEST_FEE_CONFIG,
  buildMatchEngine,
  makeTestIdentity,
  parseWalletConnectJson,
  seedMessage,
  signPriceMessage,
  walletSignTransaction,
  type SignedTestMessage,
} from './fixtures.js';

const START_TS = 1_760_000_000;
const SERIES = 'USD-HEDGE-7D';
const NO_REFERENCE = new PriceGuard({ fetchReference: null, maxDeviationBps: 200 });

type Identity = ReturnType<typeof makeTestIdentity>;

let engineBinary = '';
beforeAll(() => {
  engineBinary = buildMatchEngine();
}, 300_000);

/** A chain that, like a node, only accepts transactions that are valid under the 2026 rules and final. */
class ValidatingChain extends FakeChain {
  override async sendRawTransaction(transactionHex: string): Promise<string> {
    const transaction = decodeTransaction(hexToBin(transactionHex));
    if (typeof transaction === 'string') throw new Error(transaction);
    if (transaction.locktime >= 500_000_000 && transaction.locktime >= this.medianTimePast) {
      throw new Error('bad-txns-nonfinal');
    }
    const sources = transaction.inputs.map((input): Output => {
      const txid = binToHex(input.outpointTransactionHash);
      const unspent = [...this.utxos.values()].flat();
      if (!unspent.some((u) => u.txid === txid && u.vout === input.outpointIndex)) {
        throw new Error('bad-txns-inputs-missingorspent');
      }
      const source = decodeTransaction(hexToBin(this.transactions.get(txid)!));
      if (typeof source === 'string') throw new Error(source);
      return source.outputs[input.outpointIndex];
    });
    const verdict = verifyTransaction(transaction, sources);
    if (verdict !== true) throw new Error(verdict);
    const paid = sources.reduce((sum, output) => sum + output.valueSatoshis, 0n);
    const sent = transaction.outputs.reduce((sum, output) => sum + output.valueSatoshis, 0n);
    if (paid - sent < BigInt(transactionHex.length / 2)) throw new Error('min relay fee not met');
    return super.sendRawTransaction(transactionHex);
  }
}

/** Signs a cancel the way wallets do: the zeroed 65-byte placeholder becomes the signature. */
function walletSignCancel(walletConnectJson: string, wif: string): string {
  const request = parseWalletConnectJson(walletConnectJson) as {
    transaction: string;
    sourceOutputs: Array<Input & Output & { contract?: { redeemScript: Uint8Array } }>;
  };
  const key = decodePrivateKeyWif(wif);
  if (typeof key === 'string') throw new Error(key);
  const transaction = decodeTransaction(hexToBin(request.transaction));
  if (typeof transaction === 'string') throw new Error(transaction);
  const type = SigningSerializationFlag.allOutputs | SigningSerializationFlag.forkId;
  const serialization = generateSigningSerializationBCH(
    { inputIndex: 0, sourceOutputs: request.sourceOutputs, transaction },
    {
      coveredBytecode: request.sourceOutputs[0].contract!.redeemScript,
      signingSerializationType: Uint8Array.of(type),
    },
  );
  const signature = secp256k1.signMessageHashSchnorr(key.privateKey, hash256(serialization));
  if (typeof signature === 'string') throw new Error(signature);
  const unlocking = binToHex(transaction.inputs[0].unlockingBytecode);
  const placeholder = binToHex(SIGNATURE_PLACEHOLDER);
  expect(unlocking.split(placeholder)).toHaveLength(2);
  const signed = unlocking.replace(placeholder, `${binToHex(signature)}${type.toString(16)}`);
  return binToHex(
    encodeTransaction({
      ...transaction,
      inputs: [{ ...transaction.inputs[0], unlockingBytecode: hexToBin(signed) }],
    }),
  );
}

async function createFixture(options: { priceGuard?: PriceGuard; maxLots?: number; withEngine?: boolean } = {}) {
  const oracle = makeTestIdentity(7);
  const entry: OracleCatalogEntry = { ...ORACLE_CATALOG[0], publicKey: oracle.publicKeyHex };
  let clockMs = (START_TS + 30) * 1000;
  let message = await signPriceMessage(oracle.wif, START_TS, 100, 40_000);
  const chain = new ValidatingChain();
  let salt = 0;

  /** An independent operator: own database, same chain and oracle. */
  const operator = async (feeConfig = TEST_FEE_CONFIG) => {
    const store = new StateStore(':memory:');
    await store.init();
    const oracleService = new OracleService({ primaryUrl: null, fallbackUrl: null });
    seedMessage(oracleService, oracle.publicKeyHex, message);
    const events: string[] = [];
    const service = new OnchainOfferService({
      store,
      chain,
      oracleService,
      anyhedgeService: new AnyHedgeService(
        feeConfig,
        new AnyHedgeManager({ networkProvider: new CapturingNetworkProvider() as never }),
      ),
      engine: options.withEngine === false ? null : new RustMatchEngine(engineBinary),
      priceGuard: options.priceGuard ?? NO_REFERENCE,
      feeConfig,
      network: 'mainnet',
      oracleCatalog: [entry],
      unitCodes: ['USD'],
      maxLots: options.maxLots ?? 100_000,
      maxPriceMoveBps: 100,
      onEvent: (event) => events.push(event.type),
      now: () => clockMs,
    });
    return { store, oracleService, service, events };
  };
  const main = await operator();
  const operators = [main];

  return {
    ...main,
    chain,
    oracle,
    entry,
    shorty: makeTestIdentity(11),
    longy: makeTestIdentity(22),
    third: makeTestIdentity(33),
    get message(): SignedTestMessage {
      return message;
    },
    setClock: (ms: number): void => {
      clockMs = ms;
    },
    advance: (ms: number): void => {
      clockMs += ms;
    },
    async addOperator(feeConfig = TEST_FEE_CONFIG) {
      const added = await operator(feeConfig);
      operators.push(added);
      return added;
    },
    async nextPrice(price = 40_000): Promise<void> {
      const previous = message;
      message = await signPriceMessage(oracle.wif, previous.timestamp + 60, previous.sequence + 1, price);
      clockMs = Math.max(clockMs, (message.timestamp + 5) * 1000);
      for (const { oracleService } of operators) {
        seedMessage(oracleService, oracle.publicKeyHex, message, previous);
      }
    },
    fund(who: Identity, satoshis = 1_000_000_000n): string[] {
      salt += 1;
      return chain.fund(who.address, [satoshis], salt);
    },
    async post(
      who: Identity,
      side: 'short' | 'long',
      lots: number,
      limitPremiumBps: number,
      extra: Partial<PrepareOfferRequest> = {},
    ): Promise<OnchainOffer> {
      const prepared = await main.service.prepareOffer({
        seriesId: SERIES,
        side,
        ownerPubkey: who.publicKeyHex,
        lots,
        limitPremiumBps,
        fundingOutpoints: this.fund(who),
        changeAddress: who.address,
        ...extra,
      });
      return main.service.submitOffer({
        transactionHex: walletSignTransaction(prepared.walletConnectRequest, who.wif),
      });
    },
  };
}

const balance = (chain: FakeChain, address: string): bigint =>
  (chain.utxos.get(address) ?? []).reduce((sum, coin) => sum + coin.satoshis, 0n);

describe('posting on-chain offers', () => {
  it('locks the coins in the covenant and lists the offer from the transaction alone', async () => {
    const fx = await createFixture();
    const offer = await fx.post(fx.shorty, 'short', 10, 20);
    expect(offer).toMatchObject({ status: 'open', seriesId: SERIES, originalLots: 10, fills: [] });
    expect(offer.terms).toMatchObject({ side: 'short', lots: 10, limitPremiumBps: 20 });
    expect(offer).not.toHaveProperty('pendingSpends');
    expect(balance(fx.chain, offer.address)).toBe(BigInt(offer.satoshis));
    expect(fx.service.list({ seriesId: SERIES })).toEqual([offer]);
    expect(fx.service.list({ seriesId: 'USD-HEDGE-1D' })).toEqual([]);

    // Another operator finds the same offer with nothing but the txid.
    const other = await fx.addOperator();
    expect(await other.service.submitOffer({ txid: offer.txid })).toMatchObject({
      id: offer.id,
      terms: offer.terms,
      satoshis: offer.satoshis,
    });
    // Sending it twice changes nothing.
    await other.service.submitOffer({ txid: offer.txid });
    expect(other.service.list()).toHaveLength(1);
  });

  it('refuses transactions without a listable offer', async () => {
    const fx = await createFixture({ maxLots: 10 });
    const plain = fx.fund(fx.shorty)[0].split(':')[0];
    await expect(fx.service.submitOffer({ txid: plain })).rejects.toThrow(/announces no valid offer/);
    await expect(fx.service.submitOffer({ txid: 'zz' })).rejects.toThrow(/64-character txid/);
    await expect(fx.post(fx.shorty, 'short', 11, 20)).rejects.toThrow('lots must be an integer from 1 to 10.');
    await expect(fx.post(fx.shorty, 'short', 10, 20, { seriesId: 'EUR-HEDGE-7D' })).rejects.toThrow(/not listed/);
    await expect(
      fx.post(fx.shorty, 'short', 10, 20, { fundingOutpoints: fx.fund(fx.shorty, 100_000n) }),
    ).rejects.toThrow();
    expect(fx.service.list()).toEqual([]);

    // A spent offer cannot be listed later.
    const offer = await fx.post(fx.shorty, 'short', 10, 20);
    const cancel = fx.service.prepareCancel(offer.id);
    await fx.service.submitSpend(offer.id, walletSignCancel(cancel.walletConnectRequest, fx.shorty.wif));
    const other = await fx.addOperator();
    await expect(other.service.submitOffer({ txid: offer.txid })).rejects.toThrow(/already spent/);
  });
});

describe('matching on-chain offers', () => {
  it('fills two crossing offers into a funded contract at the first price signed after both', async () => {
    const fx = await createFixture();
    const short = await fx.post(fx.shorty, 'short', 10, 20);
    const long = await fx.post(fx.longy, 'long', 10, 10);
    // The price known when the offers were posted never fills them.
    expect(await fx.service.matchOffers()).toBe(0);
    await fx.nextPrice(40_100);
    expect(await fx.service.matchOffers()).toBe(1);

    const [contract] = fx.store.getContracts();
    expect(contract).toMatchObject({
      status: 'funded',
      seriesId: SERIES,
      shortOrderId: short.id,
      longOrderId: long.id,
      shortPayoutAddress: fx.shorty.address,
      longPayoutAddress: fx.longy.address,
      startingOracleMessage: fx.message.messageHex,
      maturityTimestamp: String(fx.message.timestamp + 604_800),
    });
    expect(contract.premiumBps).toBeGreaterThanOrEqual(10);
    expect(contract.premiumBps).toBeLessThanOrEqual(20);
    expect(balance(fx.chain, contract.contractAddress)).toBe(BigInt(contract.fundingSatoshis!));

    // Settlement fees go to the configured recipients, and the record says exactly what was paid.
    expect(contract.devFeeOutputs.map((fee) => fee.address)).toEqual(
      TEST_FEE_CONFIG.recipients.map((recipient) => recipient.address),
    );
    for (const fee of contract.devFeeOutputs) {
      expect(BigInt(fee.satoshis)).toBeGreaterThan(0n);
      expect(balance(fx.chain, fee.address)).toBe(BigInt(fee.satoshis));
    }
    expect(fx.service.get(short.id)).toMatchObject({ status: 'filled', closedTxid: contract.fundingTxId });
    expect(fx.service.get(long.id)?.fills).toEqual([
      expect.objectContaining({ contractAddress: contract.contractAddress, lots: 10, startPrice: 40_100 }),
    ]);
    expect(fx.events.filter((type) => type === 'contract_created')).toHaveLength(1);

    // Both owners got what their offers did not use back in the same transaction.
    const amounts = hedgeAmounts(short.terms, 40_100n, 10);
    const longChange = balance(fx.chain, fx.longy.address);
    expect(longChange).toBeGreaterThan(1_000_000_000n - amounts.longInput - 10_000n);
  });

  it('keeps the rest of a partly filled offer on the chain and fills it later', async () => {
    const fx = await createFixture();
    const short = await fx.post(fx.shorty, 'short', 10, 20);
    await fx.post(fx.longy, 'long', 4, 10);
    await fx.nextPrice();
    expect(await fx.service.matchOffers()).toBe(1);
    const rest = fx.service.get(short.id)!;
    expect(rest).toMatchObject({ status: 'open', id: short.id, originalLots: 10, vout: 1 });
    expect(rest.terms.lots).toBe(6);
    expect(rest.txid).not.toBe(short.txid);
    expect(balance(fx.chain, rest.address)).toBe(BigInt(rest.satoshis));

    await fx.post(fx.third, 'long', 6, 10);
    await fx.nextPrice();
    expect(await fx.service.matchOffers()).toBe(1);
    expect(fx.service.get(short.id)).toMatchObject({ status: 'filled' });
    expect(fx.service.get(short.id)?.fills.map((fill) => fill.lots)).toEqual([4, 6]);
    expect(fx.store.getContracts()).toHaveLength(2);
  });

  it('does not match prices that do not cross, or fills below an offer minimum', async () => {
    const fx = await createFixture();
    await fx.post(fx.shorty, 'short', 10, 9);
    await fx.post(fx.longy, 'long', 10, 10);
    await fx.nextPrice();
    expect(await fx.service.matchOffers()).toBe(0);

    const strict = await createFixture();
    const short = await strict.post(strict.shorty, 'short', 10, 20, { minFillLots: 5 });
    const small = await strict.post(strict.longy, 'long', 4, 10);
    await strict.nextPrice();
    expect(await strict.service.matchOffers()).toBe(0);
    await strict.post(strict.third, 'long', 5, 5);
    await strict.nextPrice();
    // 5 lots reach the minimum. The 4-lot long stays below it and waits.
    expect(await strict.service.matchOffers()).toBe(1);
    expect(strict.service.get(short.id)?.fills.map((fill) => fill.lots)).toEqual([5]);
    expect(strict.service.get(small.id)).toEqual(small);
  });

  it('is not held up by many offers too small for a large one', async () => {
    const fx = await createFixture();
    const short = await fx.post(fx.shorty, 'short', 100, 20, { minFillLots: 50 });
    for (let i = 0; i < 12; i += 1) await fx.post(fx.third, 'long', 1, 1);
    const long = await fx.post(fx.longy, 'long', 60, 10);
    await fx.nextPrice();
    expect(await fx.service.matchOffers()).toBe(1);
    expect(fx.service.get(short.id)?.fills.map((fill) => fill.lots)).toEqual([60]);
    expect(fx.service.get(long.id)?.status).toBe('filled');
  });

  it('matches nothing while the oracle price disagrees with Chainlink', async () => {
    const priceGuard = new PriceGuard({
      fetchReference: async () => ({ price: 500, updatedAtMs: Date.now() }),
      maxDeviationBps: 200,
    });
    await priceGuard.refresh();
    const fx = await createFixture({ priceGuard });
    const short = await fx.post(fx.shorty, 'short', 10, 20);
    await fx.post(fx.longy, 'long', 10, 10);
    await fx.nextPrice();
    expect(await fx.service.matchOffers()).toBe(0);
    await expect(
      fx.service.prepareTake(short.id, {
        takerPubkey: fx.third.publicKeyHex,
        lots: 10,
        fundingOutpoints: fx.fund(fx.third),
        changeAddress: fx.third.address,
      }),
    ).rejects.toThrow(/New contracts are paused/);
  });

  it('lists offers but matches nothing without the engine', async () => {
    const fx = await createFixture({ withEngine: false });
    await fx.post(fx.shorty, 'short', 10, 20);
    await fx.post(fx.longy, 'long', 10, 10);
    await fx.nextPrice();
    expect(await fx.service.matchOffers()).toBe(0);
    expect(fx.service.list()).toHaveLength(2);
  });
});

describe('taking an offer with own coins', () => {
  for (const side of ['short', 'long'] as const) {
    it(`fills part of a ${side} offer`, async () => {
      const fx = await createFixture();
      const offer = await fx.post(fx.shorty, side, 10, 15);
      await fx.nextPrice();
      const prepared = await fx.service.prepareTake(offer.id, {
        takerPubkey: fx.third.publicKeyHex,
        lots: 4,
        fundingOutpoints: fx.fund(fx.third),
        changeAddress: fx.third.address,
      });
      // Unsigned, it is worthless.
      await expect(fx.service.submitSpend(offer.id, prepared.unsignedTransactionHex)).rejects.toThrow(/not valid/);
      const signed = walletSignTransaction(prepared.walletConnectRequest, fx.third.wif);
      const updated = await fx.service.submitSpend(offer.id, signed);
      expect(updated).toMatchObject({ status: 'open', terms: { lots: 6 } });
      const contract = fx.store.getContract(prepared.contractAddress!)!;
      expect(contract).toMatchObject({ status: 'funded', premiumBps: 15 });
      expect(side === 'short' ? contract.longPayoutAddress : contract.shortPayoutAddress).toBe(fx.third.address);
      expect(balance(fx.chain, fx.third.address)).toBe(1_000_000_000n - BigInt(prepared.takerPaysSatoshis!));
    });
  }

  it('refuses the owner, amounts below the minimum and a price that moved on', async () => {
    const fx = await createFixture();
    const offer = await fx.post(fx.shorty, 'short', 10, 15, { minFillLots: 3 });
    await fx.nextPrice();
    const take = (who: Identity, lots: number) =>
      fx.service.prepareTake(offer.id, {
        takerPubkey: who.publicKeyHex,
        lots,
        fundingOutpoints: fx.fund(who),
        changeAddress: who.address,
      });
    await expect(take(fx.shorty, 10)).rejects.toThrow(/own offer/);
    await expect(take(fx.third, 2)).rejects.toThrow(/cannot be filled now/);
    await expect(take(fx.third, 11)).rejects.toThrow(/cannot be filled now/);
    const prepared = await take(fx.third, 3);
    const signed = walletSignTransaction(prepared.walletConnectRequest, fx.third.wif);
    await fx.nextPrice(40_405);
    await expect(fx.service.submitSpend(offer.id, signed)).rejects.toThrow(/price moved/);
    await fx.nextPrice(40_404);
    await expect(fx.service.submitSpend(offer.id, signed)).resolves.toMatchObject({ terms: { lots: 7 } });
  });
});

/** When the start price in a prepared take was signed. */
function signedAt(prepared: { unsignedTransactionHex: string }): number {
  const transaction = decodeTransaction(hexToBin(prepared.unsignedTransactionHex));
  if (typeof transaction === 'string') throw new Error(transaction);
  const input = transaction.inputs.find((candidate) => candidate.unlockingBytecode.length > 0);
  const spend = decodeOfferSpend(input!.unlockingBytecode);
  if (spend.kind !== 'fill') throw new Error('not a fill');
  return parseStartMessage(spend.start.messageHex).timestamp;
}

describe('what a signer checks before signing', () => {
  const coinsOf = (chain: FakeChain, who: Identity, outpoints: string[]): PlainCoin[] =>
    outpoints.map((outpoint) => {
      const [txid, vout] = outpoint.split(':');
      const coin = chain.utxos.get(who.address)!.find((u) => u.txid === txid && u.vout === Number(vout))!;
      return { ...coin, lockingBytecode: addressToLocking(who.address) };
    });

  it('accepts the offer that was asked for and nothing else', async () => {
    const fx = await createFixture();
    const fundingOutpoints = fx.fund(fx.shorty);
    const request: PrepareOfferRequest = {
      seriesId: SERIES,
      side: 'short',
      ownerPubkey: fx.shorty.publicKeyHex,
      lots: 10,
      minFillLots: 2,
      limitPremiumBps: 20,
      validForSeconds: 3_600,
      fundingOutpoints,
      changeAddress: fx.shorty.address,
    };
    const prepared = await fx.service.prepareOffer(request);
    const args = { request, prepared, coins: coinsOf(fx.chain, fx.shorty, fundingOutpoints), oracle: fx.entry };
    expect(checkPreparedOffer(args).satoshis.toString()).toBe(prepared.satoshis);

    const changes: Array<Partial<PrepareOfferRequest>> = [
      { lots: 9 },
      { minFillLots: 1 },
      { limitPremiumBps: 19 },
      { side: 'long' },
      { ownerPubkey: fx.third.publicKeyHex },
      { validForSeconds: 3_601 },
      { seriesId: 'USD-HEDGE-1D' },
      { changeAddress: fx.third.address },
    ];
    for (const change of changes) {
      expect(() => checkPreparedOffer({ ...args, request: { ...request, ...change } }), JSON.stringify(change)).toThrow();
    }
    expect(() => checkPreparedOffer({ ...args, oracle: { ...fx.entry, publicKey: fx.third.publicKeyHex } })).toThrow(
      /does not have the terms/,
    );
    expect(() => checkPreparedOffer({ ...args, prepared: { ...prepared, satoshis: '1' } })).toThrow(/different amount/);
  });

  for (const side of ['short', 'long'] as const) {
    for (const lots of [4, 10]) {
      it(`accepts a real take of ${lots} of 10 lots from a ${side} offer and rejects a changed one`, async () => {
        const fx = await createFixture();
        const offer = await fx.post(fx.shorty, side, 10, 15);
        await fx.nextPrice();
        const fundingOutpoints = fx.fund(fx.third);
        const prepared = await fx.service.prepareTake(offer.id, {
          takerPubkey: fx.third.publicKeyHex,
          lots,
          fundingOutpoints,
          changeAddress: fx.third.address,
        });
        const args = {
          offer,
          prepared,
          takerPubkey: fx.third.publicKeyHex,
          lots,
          coins: coinsOf(fx.chain, fx.third, fundingOutpoints),
          changeAddress: fx.third.address,
          oracle: fx.entry,
          currentPrice: 40_000,
          now: signedAt(prepared) + 30,
        };
        const checked = checkPreparedTake(args);
        expect(checked.takerPays.toString()).toBe(prepared.takerPaysSatoshis);
        expect(checked.contractAddress).toBe(prepared.contractAddress);
        expect(checked.feeSatoshis).toBeGreaterThan(0n);

        const transaction = decodeTransaction(hexToBin(prepared.unsignedTransactionHex));
        if (typeof transaction === 'string') throw new Error(transaction);
        const tampered = (index: number, delta: bigint): string =>
          binToHex(
            encodeTransaction({
              ...transaction,
              outputs: transaction.outputs.map((output, i) =>
                i === index ? { ...output, valueSatoshis: output.valueSatoshis + delta } : output,
              ),
            }),
          );
        for (const index of [0, 1, 2]) {
          expect(() =>
            checkPreparedTake({ ...args, prepared: { ...prepared, unsignedTransactionHex: tampered(index, -1n) } }),
          ).toThrow();
        }
        expect(() => checkPreparedTake({ ...args, takerPubkey: fx.longy.publicKeyHex })).toThrow();
        expect(() => checkPreparedTake({ ...args, lots: lots - 1 })).toThrow();
        expect(() => checkPreparedTake({ ...args, currentPrice: 40_404 })).not.toThrow();
        expect(() => checkPreparedTake({ ...args, currentPrice: 40_405 })).toThrow(/more than 1% away/);
        expect(() => checkPreparedTake({ ...args, currentPrice: Number.NaN })).toThrow(/more than 1% away/);
        expect(() => checkPreparedTake({ ...args, now: signedAt(prepared) + 600 })).not.toThrow();
        expect(() => checkPreparedTake({ ...args, now: signedAt(prepared) + 601 })).toThrow(/signed 601 seconds ago/);
        expect(() => checkPreparedTake({ ...args, changeAddress: fx.longy.address })).toThrow();
      });
    }
  }

  it('rejects a take whose settlement fee is out of line', async () => {
    const fx = await createFixture();
    const greedy = await fx.addOperator({ ...TEST_FEE_CONFIG, feeMultiplier: 20 });
    const offer = await fx.post(fx.shorty, 'long', 10, 15);
    await greedy.service.submitOffer({ txid: offer.txid });
    await fx.nextPrice();
    const fundingOutpoints = fx.fund(fx.third);
    const take = { takerPubkey: fx.third.publicKeyHex, lots: 10, fundingOutpoints, changeAddress: fx.third.address };
    const args = {
      ...take,
      offer,
      coins: coinsOf(fx.chain, fx.third, fundingOutpoints),
      oracle: fx.entry,
      currentPrice: 40_000,
      now: offer.terms.validFrom + 60,
    };
    const fair = await fx.service.prepareTake(offer.id, take);
    expect(() => checkPreparedTake({ ...args, prepared: fair })).not.toThrow();
    const unfair = await greedy.service.prepareTake(offer.id, take);
    expect(() => checkPreparedTake({ ...args, prepared: unfair })).toThrow(/at most \d+ is right/);
  });

  it('accepts a cancel that pays the owner and rejects any other', async () => {
    const fx = await createFixture();
    const offer = await fx.post(fx.shorty, 'short', 10, 20);
    const prepared = fx.service.prepareCancel(offer.id);
    expect(checkPreparedCancel(offer, prepared).transaction.outputs).toHaveLength(1);
    const other = { ...offer, terms: { ...offer.terms, ownerPubkey: fx.third.publicKeyHex } };
    expect(() => checkPreparedCancel(other, prepared)).toThrow(/different transaction/);
  });
});

describe('getting coins back', () => {
  it('cancels with the owner signature only', async () => {
    const fx = await createFixture();
    const offer = await fx.post(fx.shorty, 'short', 10, 20);
    const before = balance(fx.chain, fx.shorty.address);
    const { walletConnectRequest } = fx.service.prepareCancel(offer.id);
    await expect(
      fx.service.submitSpend(offer.id, walletSignCancel(walletConnectRequest, fx.third.wif)),
    ).rejects.toThrow(/not valid/);
    const cancelled = await fx.service.submitSpend(offer.id, walletSignCancel(walletConnectRequest, fx.shorty.wif));
    expect(cancelled.status).toBe('cancelled');
    const returned = balance(fx.chain, fx.shorty.address) - before;
    expect(returned).toBeGreaterThan(BigInt(offer.satoshis) - 2_000n);
    expect(() => fx.service.prepareCancel(offer.id)).toThrow('Offer is cancelled.');
  });

  it('refunds an expired offer without a signature once the chain clock has passed', async () => {
    const fx = await createFixture();
    const offer = await fx.post(fx.longy, 'long', 10, 10, { validForSeconds: 600 });
    const before = balance(fx.chain, fx.longy.address);
    fx.setClock((offer.terms.refundTime + 5_000) * 1000);
    fx.chain.medianTimePast = offer.terms.refundTime;
    expect(await fx.service.refundExpired()).toBe(0);
    fx.chain.medianTimePast = offer.terms.refundTime + 1;
    expect(await fx.service.refundExpired()).toBe(1);
    expect(fx.service.get(offer.id)?.status).toBe('refunded');
    expect(balance(fx.chain, fx.longy.address) - before).toBeGreaterThan(BigInt(offer.satoshis) - 2_000n);
    expect(await fx.service.refundExpired()).toBe(0);
  });
});

describe('following the chain', () => {
  it('records a fill another operator made, with the fees it really paid', async () => {
    const fx = await createFixture();
    const short = await fx.post(fx.shorty, 'short', 10, 20);
    const long = await fx.post(fx.longy, 'long', 10, 10);
    const other = await fx.addOperator({ ...TEST_FEE_CONFIG, bps: 0, recipients: [] } as typeof TEST_FEE_CONFIG);
    await other.service.submitOffer({ txid: short.txid });
    await other.service.submitOffer({ txid: long.txid });
    await fx.nextPrice();
    expect(await other.service.matchOffers()).toBe(1);
    expect(fx.service.get(short.id)?.status).toBe('open');

    await fx.service.refresh();
    expect(fx.service.get(short.id)?.status).toBe('filled');
    expect(fx.service.get(long.id)?.status).toBe('filled');
    const [mine] = fx.store.getContracts();
    const [theirs] = other.store.getContracts();
    expect(mine).toMatchObject({
      contractAddress: theirs.contractAddress,
      status: 'funded',
      devFeeOutputs: [],
      totalDevFeeSatoshis: '0',
    });
  });

  it('puts an offer back when its fill disappears before confirming, and only then', async () => {
    const fx = await createFixture();
    const short = await fx.post(fx.shorty, 'short', 10, 20);
    const long = await fx.post(fx.longy, 'long', 4, 10);
    await fx.nextPrice();
    await fx.service.matchOffers();
    const [contract] = fx.store.getContracts();
    fx.chain.forget(contract.fundingTxId!);

    fx.advance(9 * 60_000);
    await fx.service.refresh();
    expect(fx.service.get(long.id)?.status).toBe('filled');
    fx.advance(60_000);
    await fx.service.refresh();
    expect(fx.service.get(short.id)).toEqual(short);
    expect(fx.service.get(long.id)).toEqual(long);
    expect(fx.store.getContract(contract.contractAddress)?.status).toBe('voided');

    // The same offers can be matched again.
    await fx.nextPrice();
    await fx.nextPrice();
    expect(await fx.service.matchOffers()).toBe(1);
  });

  it('treats a confirmed fill as final', async () => {
    const fx = await createFixture();
    const short = await fx.post(fx.shorty, 'short', 10, 20);
    await fx.post(fx.longy, 'long', 10, 10);
    await fx.nextPrice();
    await fx.service.matchOffers();
    const [contract] = fx.store.getContracts();
    fx.chain.confirm(contract.fundingTxId!);
    fx.advance(60 * 60_000);
    await fx.service.refresh();
    expect(fx.store.getOnchainOffer(short.id)).toMatchObject({ status: 'filled', pendingSpends: [] });
  });

  it('drops an offer whose funding transaction never made it', async () => {
    const fx = await createFixture();
    const offer = await fx.post(fx.shorty, 'short', 10, 20);
    fx.chain.forget(offer.txid);
    await fx.service.refresh();
    expect(fx.service.get(offer.id)?.status).toBe('open');
    fx.advance(10 * 60_000 + 1);
    await fx.service.refresh();
    expect(fx.service.get(offer.id)?.status).toBe('dropped');
  });
});
