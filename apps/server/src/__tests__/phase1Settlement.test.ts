import { createHash } from 'node:crypto';
import {
  createVirtualMachineBCH2023,
  decodeTransaction,
  hexToBin,
} from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import {
  ElectrumChainClient,
  addressToElectrumScriptHash,
  parseElectrumServer,
} from '../services/chainClient.js';
import {
  addressToLockingBytecodeHex,
  expectedContractOutputSatoshis,
  verifyFundingTransaction,
} from '../services/fundingVerifier.js';
import {
  scanForSettlement,
  type SettlementWindow,
  type SignedPriceMessage,
} from '../services/settlementScanner.js';
import { validateCashAddress } from '../services/orderbookService.js';
import { SettlementWatcher } from '../services/settlementWatcher.js';
import {
  FakeChain,
  buildFundingTransaction,
  buildSpendingTransaction,
  createContractFixture,
  seedMessage,
  signPriceMessage,
} from './fixtures.js';

const WINDOW: SettlementWindow = {
  startTimestamp: 1_000n,
  maturityTimestamp: 2_000n,
  lowLiquidationPrice: 300n,
  highLiquidationPrice: 600n,
};

function msg(priceSequence: number, messageTimestamp: number, priceValue: number): SignedPriceMessage {
  return {
    messageHex: `m${priceSequence}`,
    signatureHex: `s${priceSequence}`,
    messageTimestamp,
    priceSequence,
    priceValue,
  };
}

describe('scanForSettlement', () => {
  it('liquidates at exactly the low and high liquidation prices, not one inside them', () => {
    expect(scanForSettlement(WINDOW, [msg(1, 1_000, 450), msg(2, 1_100, 300)], 1).kind).toBe(
      'liquidation',
    );
    expect(scanForSettlement(WINDOW, [msg(1, 1_000, 450), msg(2, 1_100, 301)], 1).kind).toBe(
      'none',
    );
    expect(scanForSettlement(WINDOW, [msg(1, 1_000, 450), msg(2, 1_100, 600)], 1).kind).toBe(
      'liquidation',
    );
    expect(scanForSettlement(WINDOW, [msg(1, 1_000, 450), msg(2, 1_100, 599)], 1).kind).toBe(
      'none',
    );
  });

  it('matures on the first message at maturity, not one second before', () => {
    const atMaturityMinusOne = scanForSettlement(
      WINDOW,
      [msg(1, 1_000, 450), msg(2, 1_999, 450)],
      1,
    );
    expect(atMaturityMinusOne).toEqual({ kind: 'none', nextCursorSequence: 2 });

    const result = scanForSettlement(
      WINDOW,
      [msg(1, 1_000, 450), msg(2, 1_999, 450), msg(3, 2_000, 450)],
      1,
    );
    expect(result.kind).toBe('maturation');
    if (result.kind === 'maturation') {
      expect(result.settlement.priceSequence).toBe(3);
      expect(result.previous.priceSequence).toBe(2);
    }
  });

  it('treats an out-of-bounds price at maturity as maturation, one second earlier as liquidation', () => {
    expect(
      scanForSettlement(WINDOW, [msg(1, 1_000, 450), msg(2, 2_000, 100)], 1).kind,
    ).toBe('maturation');
    expect(
      scanForSettlement(WINDOW, [msg(1, 1_000, 450), msg(2, 1_999, 100)], 1).kind,
    ).toBe('liquidation');
  });

  it('ignores out-of-bounds prices before the start timestamp', () => {
    expect(
      scanForSettlement(WINDOW, [msg(1, 990, 450), msg(2, 999, 100)], 1),
    ).toEqual({ kind: 'none', nextCursorSequence: 2 });
    expect(scanForSettlement(WINDOW, [msg(1, 990, 450), msg(2, 1_000, 100)], 1).kind).toBe(
      'liquidation',
    );
  });

  it('stops at a sequence gap instead of using a later message', () => {
    const result = scanForSettlement(
      WINDOW,
      [msg(1, 1_000, 450), msg(2, 1_100, 450), msg(4, 1_300, 100)],
      1,
    );
    expect(result).toEqual({ kind: 'none', nextCursorSequence: 2 });
  });

  it('returns the cursor unchanged when the cursor message is unknown', () => {
    expect(scanForSettlement(WINDOW, [msg(2, 1_100, 100)], 1)).toEqual({
      kind: 'none',
      nextCursorSequence: 1,
    });
  });
});

describe('verifyFundingTransaction', () => {
  it('accepts the exact contract amount with all fee outputs and rejects ±1 sat', async () => {
    const { contract } = await createContractFixture();
    const exact = buildFundingTransaction(contract);
    const ok = verifyFundingTransaction(exact.hex, contract);
    expect(ok).toEqual({
      ok: true,
      fundingOutputIndex: 0,
      fundingSatoshis: expectedContractOutputSatoshis(contract),
    });

    for (const delta of [-1n, 1n]) {
      const tx = buildFundingTransaction(contract, { contractSatoshisDelta: delta });
      expect(verifyFundingTransaction(tx.hex, contract).ok).toBe(false);
    }
  });

  it('requires every fee output at its full value; one sat less fails, one more passes', async () => {
    const { contract } = await createContractFixture();
    expect(contract.devFeeOutputs.length).toBeGreaterThan(0);
    expect(
      verifyFundingTransaction(buildFundingTransaction(contract, { feeSatoshisDelta: -1n }).hex, contract)
        .ok,
    ).toBe(false);
    expect(
      verifyFundingTransaction(buildFundingTransaction(contract, { feeSatoshisDelta: 1n }).hex, contract)
        .ok,
    ).toBe(true);
    expect(
      verifyFundingTransaction(buildFundingTransaction(contract, { omitFees: true }).hex, contract).ok,
    ).toBe(false);
  });

  it('rejects a funding tx with two contract outputs', async () => {
    const { contract } = await createContractFixture();
    const tx = buildFundingTransaction(contract, { duplicateContractOutput: true });
    expect(verifyFundingTransaction(tx.hex, contract).ok).toBe(false);
  });
});

describe('chain client helpers', () => {
  it('parses Electrum server specs and derives the transport from the port', () => {
    expect(parseElectrumServer('fulcrum.example:50002')).toEqual({
      host: 'fulcrum.example',
      port: 50002,
      scheme: 'tcp_tls',
    });
    expect(parseElectrumServer('fulcrum.example:50004')).toEqual({
      host: 'fulcrum.example',
      port: 50004,
      scheme: 'wss',
    });
    expect(parseElectrumServer('fulcrum.example:50001:tcp').scheme).toBe('tcp');
    expect(() => parseElectrumServer('fulcrum.example')).toThrow();
    expect(() => parseElectrumServer('fulcrum.example:0')).toThrow();
    expect(() => parseElectrumServer('fulcrum.example:65536')).toThrow();
    expect(() => parseElectrumServer('fulcrum.example:50002:udp')).toThrow();
  });

  it('counts a transaction as sent when the answer got lost but the chain has it', async () => {
    const { txid, hex } = buildSpendingTransaction('ab'.repeat(32), 0);
    let known: string | Error = new Error('No such mempool or blockchain transaction.');
    const client = new ElectrumChainClient({
      sendRawTransaction: async () => {
        throw new Error('internal error: bitcoind request timed out');
      },
      getRawTransaction: async (id: string) => {
        if (id !== txid || known instanceof Error) throw known;
        return known;
      },
    } as never);
    await expect(client.sendRawTransaction(hex)).rejects.toThrow(/timed out/);
    known = buildSpendingTransaction('ab'.repeat(32), 1).hex;
    await expect(client.sendRawTransaction(hex)).rejects.toThrow(/timed out/);
    known = hex;
    await expect(client.sendRawTransaction(hex)).resolves.toBe(txid);
  });

  it('computes the Electrum script hash (reversed sha256 of the locking bytecode)', () => {
    const hash = addressToElectrumScriptHash(
      'bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue',
    );
    expect(hash).toMatch(/^[0-9a-f]{64}$/);
    const bytecode = Buffer.from(
      addressToLockingBytecodeHex('bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue'),
      'hex',
    );
    const expected = Buffer.from(createHash('sha256').update(bytecode).digest())
      .reverse()
      .toString('hex');
    expect(hash).toBe(expected);
  });
});

/** Runs the covenant with libauth's BCH VM: proves the payout tx is consensus-valid. */
function expectCovenantAccepts(payoutHex: string, contractAddress: string, fundingSatoshis: bigint) {
  const transaction = decodeTransaction(hexToBin(payoutHex));
  if (typeof transaction === 'string') throw new Error(transaction);
  const vm = createVirtualMachineBCH2023();
  const result = vm.verify({
    transaction,
    sourceOutputs: [
      {
        lockingBytecode: hexToBin(addressToLockingBytecodeHex(contractAddress)),
        valueSatoshis: fundingSatoshis,
      },
    ],
  });
  expect(result).toBe(true);
  return transaction;
}

describe('SettlementWatcher (Phase 1)', () => {
  it('verifies funding on-chain, then liquidates with a covenant-valid payout', async () => {
    const fx = await createContractFixture();
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract);
    const expected = expectedContractOutputSatoshis(fx.contract);
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      { txid: funding.txid, vout: 0, satoshis: expected, height: 0 },
    ]);

    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
      autoBroadcast: true,
    });

    const funded = await watcher.checkContract(fx.contract.contractAddress);
    expect(funded.status).toBe('funded');
    expect(funded.fundingTxId).toBe(funding.txid);
    expect(funded.fundingSatoshis).toBe(expected.toString());
    expect(funded.fundingVerifiedAtMs).toBeTypeOf('number');

    // Price 1 cent above the low liquidation price: nothing happens.
    const low = Number(fx.contract.lowLiquidationPrice);
    const notYet = await signPriceMessage(fx.oracle.wif, fx.startMessage.timestamp + 60, 101, low + 1);
    seedMessage(fx.oracleService, fx.oracle.publicKeyHex, notYet, fx.startMessage);
    const stillFunded = await watcher.checkContract(fx.contract.contractAddress);
    expect(stillFunded.status).toBe('funded');
    expect(stillFunded.settlementScanSequence).toBe(101);

    // Exactly the low liquidation price: liquidates and broadcasts.
    const liq = await signPriceMessage(fx.oracle.wif, fx.startMessage.timestamp + 120, 102, low);
    seedMessage(fx.oracleService, fx.oracle.publicKeyHex, liq, notYet);
    const settled = await watcher.checkContract(fx.contract.contractAddress);
    expect(settled.settlementError).toBeUndefined();
    expect(settled.status).toBe('settled');
    expect(settled.settlementType).toBe('liquidation');
    expect(settled.settlementEvaluation?.settlementMessageHex).toBe(liq.messageHex);
    expect(settled.settlementEvaluation?.previousMessageHex).toBe(notYet.messageHex);

    const payoutHex = fx.provider.sent.get(settled.settlementTxId ?? '');
    expect(payoutHex).toBeDefined();
    const payout = expectCovenantAccepts(payoutHex!, fx.contract.contractAddress, expected);
    expect(payout.outputs.map((o) => o.valueSatoshis.toString())).toEqual([
      settled.settlementEvaluation?.shortPayoutSatoshis,
      settled.settlementEvaluation?.longPayoutSatoshis,
    ]);

    // Mutation: the covenant fixes both payouts, so moving 1 sat must fail.
    const tampered = {
      ...payout,
      outputs: [
        { ...payout.outputs[0], valueSatoshis: payout.outputs[0].valueSatoshis - 1n },
        { ...payout.outputs[1], valueSatoshis: payout.outputs[1].valueSatoshis + 1n },
      ],
    };
    const tamperedResult = createVirtualMachineBCH2023().verify({
      transaction: tampered,
      sourceOutputs: [
        {
          lockingBytecode: hexToBin(addressToLockingBytecodeHex(fx.contract.contractAddress)),
          valueSatoshis: expected,
        },
      ],
    });
    expect(tamperedResult).not.toBe(true);
  }, 20_000);

  it('matures with the first message at maturity and its predecessor', async () => {
    const fx = await createContractFixture(7_200);
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract);
    const expected = expectedContractOutputSatoshis(fx.contract);
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      { txid: funding.txid, vout: 0, satoshis: expected, height: 900_000 },
    ]);
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
      autoBroadcast: true,
    });

    const maturity = Number(fx.contract.maturityTimestamp);
    const before = await signPriceMessage(fx.oracle.wif, maturity - 1, 101, 41_000);
    const at = await signPriceMessage(fx.oracle.wif, maturity, 102, 41_000);
    seedMessage(fx.oracleService, fx.oracle.publicKeyHex, before, fx.startMessage);
    seedMessage(fx.oracleService, fx.oracle.publicKeyHex, at, before);

    const settled = await watcher.checkContract(fx.contract.contractAddress);
    expect(settled.settlementError).toBeUndefined();
    expect(settled.status).toBe('settled');
    expect(settled.settlementType).toBe('maturation');
    expect(settled.fundingHeight).toBe(900_000);
    expectCovenantAccepts(
      fx.provider.sent.get(settled.settlementTxId ?? '')!,
      fx.contract.contractAddress,
      expected,
    );
  }, 20_000);

  it('reads on until it reaches a maturity more than one check away', async () => {
    const fx = await createContractFixture(86_400);
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract);
    const expected = expectedContractOutputSatoshis(fx.contract);
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      { txid: funding.txid, vout: 0, satoshis: expected, height: 900_000 },
    ]);
    // One message a minute for a day is 1,440; pages of 10 with 20 pages per check read 200 at a time.
    let previous = fx.startMessage;
    for (let minute = 1; minute <= 1_440; minute += 1) {
      const next = await signPriceMessage(fx.oracle.wif, fx.startMessage.timestamp + minute * 60, 100 + minute, 40_000);
      seedMessage(fx.oracleService, fx.oracle.publicKeyHex, next, previous);
      previous = next;
    }
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
      autoBroadcast: true,
      scanPageSize: 10,
    });
    expect((await watcher.checkContract(fx.contract.contractAddress)).status).toBe('funded');

    let steps = 0;
    const settled = await watcher.checkUntilCaughtUp(fx.contract.contractAddress, () => {
      steps += 1;
    });
    expect(steps).toBeGreaterThan(3);
    expect(settled.status).toBe('settled');
    expect(settled.settlementType).toBe('maturation');
  }, 60_000);

  it('stops when the relay has no more prices and the contract is still running', async () => {
    const fx = await createContractFixture(86_400);
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract);
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      { txid: funding.txid, vout: 0, satoshis: expectedContractOutputSatoshis(fx.contract), height: 0 },
    ]);
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
      autoBroadcast: true,
    });
    const pending = await watcher.checkUntilCaughtUp(fx.contract.contractAddress);
    expect(pending.status).toBe('funded');
    expect(fx.provider.sent.size).toBe(0);
  }, 20_000);

  it('leaves a ready contract unbroadcast when auto-broadcast is off', async () => {
    const fx = await createContractFixture();
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract);
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      {
        txid: funding.txid,
        vout: 0,
        satoshis: expectedContractOutputSatoshis(fx.contract),
        height: 0,
      },
    ]);
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
      autoBroadcast: false,
    });
    const liq = await signPriceMessage(fx.oracle.wif, fx.startMessage.timestamp + 60, 101, 1);
    seedMessage(fx.oracleService, fx.oracle.publicKeyHex, liq, fx.startMessage);

    const ready = await watcher.checkContract(fx.contract.contractAddress);
    expect(ready.status).toBe('settlement_ready');
    expect(fx.provider.sent.size).toBe(0);

    const settled = await watcher.settle(fx.contract.contractAddress);
    expect(settled.status).toBe('settled');
    expect(fx.provider.sent.size).toBe(1);
  }, 20_000);

  it('keeps a contract unfunded and records why when the on-chain amount is 1 sat short', async () => {
    const fx = await createContractFixture();
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract, { contractSatoshisDelta: -1n });
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      {
        txid: funding.txid,
        vout: 0,
        satoshis: expectedContractOutputSatoshis(fx.contract) - 1n,
        height: 0,
      },
    ]);
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
    });
    const result = await watcher.verifyFunding(fx.contract.contractAddress);
    expect(result.status).toBe('awaiting_funding');
    expect(result.fundingIssue).toMatch(/expected exactly/);
  });

  it('rejects a funding tx that skips the fee outputs', async () => {
    const fx = await createContractFixture();
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract, { omitFees: true });
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      {
        txid: funding.txid,
        vout: 0,
        satoshis: expectedContractOutputSatoshis(fx.contract),
        height: 0,
      },
    ]);
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
    });
    const result = await watcher.verifyFunding(fx.contract.contractAddress);
    expect(result.status).toBe('awaiting_funding');
    expect(result.fundingIssue).toMatch(/Missing settlement fee output/);
  });

  it('marks a funded contract settled externally when its UTXO is spent elsewhere', async () => {
    const fx = await createContractFixture();
    const chain = new FakeChain();
    const funding = buildFundingTransaction(fx.contract);
    chain.transactions.set(funding.txid, funding.hex);
    chain.utxos.set(fx.contract.contractAddress, [
      {
        txid: funding.txid,
        vout: 0,
        satoshis: expectedContractOutputSatoshis(fx.contract),
        height: 0,
      },
    ]);
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
      autoBroadcast: true,
    });
    await watcher.checkContract(fx.contract.contractAddress);

    // An empty answer, or somebody else's payment to the address, does not mean the coin was spent.
    const unrelated = buildSpendingTransaction('ab'.repeat(32), 0);
    const wrongOutput = buildSpendingTransaction(funding.txid, 1);
    const payout = buildSpendingTransaction(funding.txid, 0);
    for (const { txid, hex } of [unrelated, wrongOutput, payout]) chain.transactions.set(txid, hex);
    chain.utxos.set(fx.contract.contractAddress, []);
    expect((await watcher.checkContract(fx.contract.contractAddress)).status).toBe('funded');
    const history = [funding, unrelated, wrongOutput].map(({ txid }) => ({ txid, height: 900_000 }));
    chain.history.set(fx.contract.contractAddress, history);
    expect((await watcher.checkContract(fx.contract.contractAddress)).status).toBe('funded');

    chain.history.set(fx.contract.contractAddress, [...history, { txid: payout.txid, height: 900_001 }]);
    const settled = await watcher.checkContract(fx.contract.contractAddress);
    expect(settled.status).toBe('settled');
    expect(settled.settlementType).toBe('external');
    expect(settled.settlementTxId).toBe(payout.txid);
    expect(fx.provider.sent.size).toBe(0);
  });

  it('settles every coin when the same contract was funded twice', async () => {
    const fx = await createContractFixture();
    const chain = new FakeChain();
    const satoshis = expectedContractOutputSatoshis(fx.contract);
    const first = buildFundingTransaction(fx.contract);
    const second = 'ef'.repeat(32);
    chain.transactions.set(first.txid, first.hex);
    const address = fx.contract.contractAddress;
    chain.utxos.set(address, [{ txid: first.txid, vout: 0, satoshis, height: 0 }]);
    let clockMs = 1_000_000;
    const watcher = new SettlementWatcher({
      store: fx.store,
      oracleService: fx.oracleService,
      anyhedgeService: fx.anyhedgeService,
      chain,
      now: () => clockMs,
    });
    await watcher.checkContract(address);

    const spend = (txid: string): string => {
      const spending = buildSpendingTransaction(txid, 0);
      chain.transactions.set(spending.txid, spending.hex);
      chain.history.set(address, [...(chain.history.get(address) ?? []), { txid: spending.txid, height: 0 }]);
      chain.utxos.set(address, (chain.utxos.get(address) ?? []).filter((coin) => coin.txid !== txid));
      return spending.txid;
    };
    const firstSettlement = spend(first.txid);
    expect(await watcher.checkContract(address)).toMatchObject({ status: 'settled', settlementTxId: firstSettlement });
    // The second coin only shows up while the first one is being paid out.
    chain.utxos.get(address)!.push(
      { txid: '01'.repeat(32), vout: 0, satoshis: satoshis - 1n, height: 0 },
      { txid: '02'.repeat(32), vout: 0, satoshis, height: 0, hasToken: true },
      { txid: second, vout: 0, satoshis, height: 0 },
    );
    expect(await watcher.pollOnce()).toBe(1);
    expect(fx.store.getContract(address)).toMatchObject({
      status: 'funded',
      fundingTxId: second,
      earlierSettlements: [{ fundingTxId: first.txid, settlementTxId: firstSettlement, settlementType: 'external' }],
    });
    const secondSettlement = spend(second);
    expect(await watcher.checkContract(address)).toMatchObject({
      status: 'settled',
      fundingTxId: second,
      settlementTxId: secondSettlement,
    });
    clockMs += 24 * 60 * 60 * 1000 - 1;
    expect(await watcher.pollOnce()).toBe(1);
    clockMs += 1;
    expect(await watcher.pollOnce()).toBe(0);
  });

  it('stops polling an unfunded contract after the funding watch window', async () => {
    const fx = await createContractFixture();
    const chain = new FakeChain();
    const createdAt = fx.store.getContract(fx.contract.contractAddress)!.createdAt;
    const watchMs = 1_000;
    const at = (offset: number) =>
      new SettlementWatcher({
        store: fx.store,
        oracleService: fx.oracleService,
        anyhedgeService: fx.anyhedgeService,
        chain,
        fundingWatchMs: watchMs,
        now: () => createdAt + offset,
      });
    expect(await at(watchMs - 1).pollOnce()).toBe(1);
    expect(await at(watchMs).pollOnce()).toBe(0);
  });
});

describe('offer addresses follow the server network', () => {
  it('accepts bchtest: only on chipnet and bitcoincash: only on mainnet', () => {
    const chipnet = 'bchtest:qratgty2xnum0adzje8h7pyat6pf8ccdpsfuv5vqws';
    const mainnet = 'bitcoincash:qqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zye3kwllue';
    expect(validateCashAddress(chipnet, 'bchtest')).toBe(chipnet);
    expect(() => validateCashAddress(chipnet, 'bitcoincash')).toThrow(/bitcoincash:/);
    expect(validateCashAddress(mainnet)).toBe(mainnet);
    expect(() => validateCashAddress(mainnet, 'bchtest')).toThrow(/bchtest:/);
  });
});
