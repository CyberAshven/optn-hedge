import {
  SigningSerializationFlag,
  binToHex,
  createVirtualMachineBCH2023,
  decodeAuthenticationInstructions,
  decodePrivateKeyWif,
  decodeTransaction,
  encodeDataPush,
  encodeTransaction,
  flattenBinArray,
  generateSigningSerializationBCH,
  hash256,
  hexToBin,
  secp256k1,
  type Output,
} from '@bitauth/libauth';
import { decodeExtendedJson, type ContractData } from '@generalprotocols/anyhedge';
import type { MatchedContract } from '@optn-hedge/shared';
import { describe, expect, it } from 'vitest';
import { addressToLockingBytecodeHex, expectedContractOutputSatoshis } from '../services/fundingVerifier.js';
import { planMutualClose, signMutualClose } from '../services/mutualClose.js';
import { parseExtendedJson } from '@wizardconnect/core';
import { sourceOutputToRelay } from '@wizardconnect/core/hdwalletv1-serialize';
import { relayContractFields } from '../../../web/src/wallet/relaySourceOutput.js';
import { MutualCloseService } from '../services/mutualCloseService.js';
import { SettlementWatcher } from '../services/settlementWatcher.js';
import {
  FakeChain,
  buildFundingTransaction,
  createContractFixture,
  makeTestIdentity,
  parseWalletConnectJson,
  type ContractFixture,
} from './fixtures.js';

// createContractFixture: maker (seed 11) is short, taker (seed 22) is long.
const SHORT = makeTestIdentity(11);
const LONG = makeTestIdentity(22);
const WINDOW_MS = 30 * 60_000;
const SIGHASH_ALL_UTXOS_FORKID =
  SigningSerializationFlag.allOutputs | SigningSerializationFlag.utxos | SigningSerializationFlag.forkId;

function privateKeyOf(wif: string): Uint8Array {
  const key = decodePrivateKeyWif(wif);
  if (typeof key === 'string') throw new Error(key);
  return key.privateKey;
}

/**
 * Acts like a wc2-bch-bcr wallet on a contract input: signs with
 * SIGHASH_ALL|UTXOS|FORKID and replaces every 65-byte zero placeholder with
 * its own signature (as mainnet-js-based wallets do).
 */
function walletSignContractInput(json: string, wif: string): string {
  const request = parseWalletConnectJson(json) as {
    transaction: string;
    sourceOutputs: Array<Output & { contract: { redeemScript: Uint8Array } }>;
  };
  const transaction = decodeTransaction(hexToBin(request.transaction));
  if (typeof transaction === 'string') throw new Error(transaction);
  const source = request.sourceOutputs[0];
  const serialization = generateSigningSerializationBCH(
    { inputIndex: 0, sourceOutputs: request.sourceOutputs, transaction },
    {
      coveredBytecode: source.contract.redeemScript,
      signingSerializationType: Uint8Array.of(SIGHASH_ALL_UTXOS_FORKID),
    },
  );
  const schnorr = secp256k1.signMessageHashSchnorr(privateKeyOf(wif), hash256(serialization));
  if (typeof schnorr === 'string') throw new Error(schnorr);
  const signature = flattenBinArray([schnorr, Uint8Array.of(SIGHASH_ALL_UTXOS_FORKID)]);
  const pushes = decodeAuthenticationInstructions(transaction.inputs[0].unlockingBytecode).map((instruction) => {
    const data = 'data' in instruction ? instruction.data : undefined;
    if (data && data.length === 65 && data.every((byte) => byte === 0)) return encodeDataPush(signature);
    return data ? encodeDataPush(data) : Uint8Array.of(instruction.opcode);
  });
  return binToHex(
    encodeTransaction({
      ...transaction,
      inputs: [{ ...transaction.inputs[0], unlockingBytecode: flattenBinArray(pushes) }],
    }),
  );
}

interface Setup {
  fx: ContractFixture;
  chain: FakeChain;
  service: MutualCloseService;
  contract: MatchedContract;
  clock: { now: number };
  fundingSatoshis: bigint;
}

async function fundedSetup(): Promise<Setup> {
  const fx = await createContractFixture();
  const chain = new FakeChain();
  const funding = buildFundingTransaction(fx.contract);
  const fundingSatoshis = expectedContractOutputSatoshis(fx.contract);
  chain.transactions.set(funding.txid, funding.hex);
  chain.utxos.set(fx.contract.contractAddress, [
    { txid: funding.txid, vout: 0, satoshis: fundingSatoshis, height: 900_000 },
  ]);
  const watcher = new SettlementWatcher({
    store: fx.store,
    oracleService: fx.oracleService,
    anyhedgeService: fx.anyhedgeService,
    chain,
    autoBroadcast: false,
  });
  const contract = await watcher.verifyFunding(fx.contract.contractAddress);
  expect(contract.status).toBe('funded');
  const clock = { now: 1_000_000 };
  const service = new MutualCloseService({
    store: fx.store,
    chain,
    anyhedgeService: fx.anyhedgeService,
    oracleService: fx.oracleService,
    settlementWatcher: watcher,
    proposalWindowMs: WINDOW_MS,
    now: () => clock.now,
  });
  return { fx, chain, service, contract, clock, fundingSatoshis };
}

function sourceOutputOf(setup: Setup): Output {
  return {
    lockingBytecode: hexToBin(addressToLockingBytecodeHex(setup.contract.contractAddress)),
    valueSatoshis: setup.fundingSatoshis,
  };
}

describe('mutual early close', () => {
  it('builds byte-for-byte the tx the AnyHedge library builds for an early maturation', async () => {
    const setup = await fundedSetup();
    const { fx, contract } = setup;
    const price = BigInt(contract.startPrice) - 123n;
    const plan = await planMutualClose(fx.anyhedgeService, contract, 'early_maturation', price);
    const ours = await setup.service.submit(contract.contractAddress, {
      side: 'short',
      kind: 'early_maturation',
      settlementPrice: price.toString(),
      signatureHex: binToHex(signMutualClose(plan, privateKeyOf(SHORT.wif))),
    });
    expect(ours.status).toBe('funded');
    expect(ours.mutualClose?.shortSigned).toBe(true);
    expect(ours.mutualClose?.longSigned).toBe(false);
    expect(setup.chain.broadcasts).toHaveLength(0);

    const closed = await setup.service.submit(contract.contractAddress, {
      side: 'long',
      signatureHex: binToHex(signMutualClose(plan, privateKeyOf(LONG.wif))),
    });
    expect(closed.status).toBe('settled');
    expect(closed.settlementType).toBe('mutual');
    expect(closed.mutualClose?.status).toBe('broadcast');
    expect(setup.chain.broadcasts).toHaveLength(1);
    const ourHex = setup.chain.broadcasts[0];

    // The library's own two-party flow with the same keys and price.
    const data = decodeExtendedJson(contract.contractDataJson!) as ContractData;
    const contractFunding = {
      fundingTransactionHash: contract.fundingTxId!,
      fundingOutputIndex: BigInt(contract.fundingOutputIndex!),
      fundingSatoshis: setup.fundingSatoshis,
    };
    const args = { contractFunding, contractParameters: data.parameters, contractMetadata: data.metadata, settlementPrice: price };
    const shortProposal = await fx.anyhedgeService.manager.signMutualEarlyMaturation({ privateKeyWIF: SHORT.wif, ...args });
    const longProposal = await fx.anyhedgeService.manager.signMutualEarlyMaturation({ privateKeyWIF: LONG.wif, ...args });
    const libraryTxid = await fx.anyhedgeService.manager.completeMutualRedemption(shortProposal, longProposal, data.parameters);
    expect(ourHex).toBe(fx.provider.sent.get(libraryTxid));
    expect(closed.settlementTxId).toBe(libraryTxid);
  }, 30_000);

  it('accepts wallet-signed transactions (SIGHASH_ALL|UTXOS) and broadcasts a VM-valid close', async () => {
    const setup = await fundedSetup();
    const { contract } = setup;
    const preview = await setup.service.preview(contract.contractAddress, 'early_maturation', contract.startPrice);
    const proposed = await setup.service.submit(contract.contractAddress, {
      side: 'long',
      kind: 'early_maturation',
      settlementPrice: contract.startPrice,
      signedTransactionHex: walletSignContractInput(preview.walletConnectRequests.long, LONG.wif),
    });
    expect(proposed.mutualClose?.proposedBy).toBe('long');
    const closed = await setup.service.submit(contract.contractAddress, {
      side: 'short',
      signedTransactionHex: walletSignContractInput(proposed.mutualClose!.walletConnectRequests.short, SHORT.wif),
    });
    expect(closed.status).toBe('settled');
    const tx = decodeTransaction(hexToBin(setup.chain.broadcasts[0]));
    if (typeof tx === 'string') throw new Error(tx);
    expect(createVirtualMachineBCH2023().verify({ transaction: tx, sourceOutputs: [sourceOutputOf(setup)] })).toBe(true);
    expect(tx.outputs.map((o) => o.valueSatoshis.toString())).toEqual([
      preview.shortPayoutSatoshis,
      preview.longPayoutSatoshis,
    ]);
    expect(binToHex(tx.outputs[0].lockingBytecode)).toBe(addressToLockingBytecodeHex(contract.shortPayoutAddress));
    expect(binToHex(tx.outputs[1].lockingBytecode)).toBe(addressToLockingBytecodeHex(contract.longPayoutAddress));
  }, 30_000);

  it('a Selene-style wallet signs through the web relay form, and the close is VM-valid', async () => {
    // Selene only signs a contract input when the relayed source output names
    // the contract and carries its redeem script, replaces just the FIRST
    // 65-byte placeholder, and always uses SIGHASH_ALL|UTXOS|FORKID.
    const seleneSign = (json: string, wif: string): string => {
      const request = parseExtendedJson(json) as { transaction: string; sourceOutputs: Array<Record<string, unknown>> };
      const relayed = JSON.parse(
        JSON.stringify(
          request.sourceOutputs.map((so) => ({
            ...sourceOutputToRelay(so as unknown as Parameters<typeof sourceOutputToRelay>[0]),
            ...relayContractFields(so),
          })),
        ),
      ) as Array<{ unlockingBytecode: string; lockingBytecode: string; valueSatoshis: string; contract?: { redeemScript?: string; artifact?: { contractName?: string } } }>;
      const so = relayed[0];
      if (!so.contract?.artifact?.contractName) throw new Error('Source output does not belong to derivation path');
      if (!so.contract.redeemScript) throw new Error('please include contract redeemScript');
      const transaction = decodeTransaction(hexToBin(request.transaction));
      if (typeof transaction === 'string') throw new Error(transaction);
      const sourceOutputs = [
        {
          ...transaction.inputs[0],
          lockingBytecode: hexToBin(so.lockingBytecode),
          valueSatoshis: BigInt(so.valueSatoshis.replace(/[^0-9]/g, '')),
        },
      ];
      const serialization = generateSigningSerializationBCH(
        { inputIndex: 0, sourceOutputs, transaction },
        { coveredBytecode: hexToBin(so.contract.redeemScript), signingSerializationType: Uint8Array.of(SIGHASH_ALL_UTXOS_FORKID) },
      );
      const schnorr = secp256k1.signMessageHashSchnorr(privateKeyOf(wif), hash256(serialization));
      if (typeof schnorr === 'string') throw new Error(schnorr);
      const placeholder = `41${'00'.repeat(65)}`;
      const unlocking = so.unlockingBytecode.replace(placeholder, `41${binToHex(schnorr)}61`);
      return binToHex(
        encodeTransaction({ ...transaction, inputs: [{ ...transaction.inputs[0], unlockingBytecode: hexToBin(unlocking) }] }),
      );
    };

    const setup = await fundedSetup();
    const { contract } = setup;
    const preview = await setup.service.preview(contract.contractAddress, 'early_maturation', contract.startPrice);
    const proposed = await setup.service.submit(contract.contractAddress, {
      side: 'short',
      kind: 'early_maturation',
      settlementPrice: contract.startPrice,
      signedTransactionHex: seleneSign(preview.walletConnectRequests.short, SHORT.wif),
    });
    const closed = await setup.service.submit(contract.contractAddress, {
      side: 'long',
      signedTransactionHex: seleneSign(proposed.mutualClose!.walletConnectRequests.long, LONG.wif),
    });
    expect(closed.status).toBe('settled');
    const tx = decodeTransaction(hexToBin(setup.chain.broadcasts[0]));
    if (typeof tx === 'string') throw new Error(tx);
    expect(createVirtualMachineBCH2023().verify({ transaction: tx, sourceOutputs: [sourceOutputOf(setup)] })).toBe(true);

    // Without the contract fields (what the relay sent before) Selene refuses.
    const bare = parseExtendedJson(preview.walletConnectRequests.short) as { sourceOutputs: Array<Record<string, unknown>> };
    const bareRelayed = sourceOutputToRelay(bare.sourceOutputs[0] as unknown as Parameters<typeof sourceOutputToRelay>[0]);
    expect('contract' in bareRelayed).toBe(false);
  }, 30_000);

  it('refund pays each side its original contract input', async () => {
    const setup = await fundedSetup();
    const preview = await setup.service.preview(setup.contract.contractAddress, 'refund');
    expect(preview.shortPayoutSatoshis).toBe(setup.contract.shortInputSatoshis);
    expect(preview.longPayoutSatoshis).toBe(setup.contract.longInputSatoshis);
    expect(preview.settlementPrice).toBeUndefined();
  }, 30_000);

  it('accepts prices exactly at the liquidation bounds and rejects one unit outside', async () => {
    const setup = await fundedSetup();
    const { contract } = setup;
    const low = BigInt(contract.lowLiquidationPrice);
    const high = BigInt(contract.highLiquidationPrice);
    const at = async (price: bigint) =>
      setup.service.preview(contract.contractAddress, 'early_maturation', price.toString());
    await expect(at(low)).resolves.toBeDefined();
    await expect(at(high)).resolves.toBeDefined();
    await expect(at(low - 1n)).rejects.toThrow(/outside the contract's liquidation bounds/);
    await expect(at(high + 1n)).rejects.toThrow(/outside the contract's liquidation bounds/);
  }, 30_000);

  it('rejects a signature from the wrong key or for different terms', async () => {
    const setup = await fundedSetup();
    const { fx, contract } = setup;
    const plan = await planMutualClose(fx.anyhedgeService, contract, 'refund');
    const shortSig = binToHex(signMutualClose(plan, privateKeyOf(SHORT.wif)));
    // Short's signature presented as long's.
    await expect(
      setup.service.submit(contract.contractAddress, { side: 'long', kind: 'refund', signatureHex: shortSig }),
    ).rejects.toThrow(/does not sign this close transaction with the long key/);
    // Short's refund signature presented for an early maturation at another price
    // (at the start price a hedge's early maturation pays exactly the refund amounts).
    await expect(
      setup.service.submit(contract.contractAddress, {
        side: 'short',
        kind: 'early_maturation',
        settlementPrice: (BigInt(contract.startPrice) - 1000n).toString(),
        signatureHex: shortSig,
      }),
    ).rejects.toThrow(/does not sign this close transaction/);
    // A wallet-signed tx whose payout was changed by 1 sat.
    const preview = await setup.service.preview(contract.contractAddress, 'refund');
    const signed = decodeTransaction(hexToBin(walletSignContractInput(preview.walletConnectRequests.short, SHORT.wif)));
    if (typeof signed === 'string') throw new Error(signed);
    const tampered = binToHex(
      encodeTransaction({
        ...signed,
        outputs: [
          { ...signed.outputs[0], valueSatoshis: signed.outputs[0].valueSatoshis + 1n },
          signed.outputs[1],
        ],
      }),
    );
    await expect(
      setup.service.submit(contract.contractAddress, { side: 'short', kind: 'refund', signedTransactionHex: tampered }),
    ).rejects.toThrow(/differs from the proposed close transaction/);
    expect(setup.chain.broadcasts).toHaveLength(0);
  }, 30_000);

  it("keeps the counterparty's signed proposal until exactly its expiry", async () => {
    const setup = await fundedSetup();
    const { fx, contract, clock } = setup;
    const refundPlan = await planMutualClose(fx.anyhedgeService, contract, 'refund');
    const proposed = await setup.service.submit(contract.contractAddress, {
      side: 'short',
      kind: 'refund',
      signatureHex: binToHex(signMutualClose(refundPlan, privateKeyOf(SHORT.wif))),
    });
    const expiresAt = proposed.mutualClose!.expiresAtMs;
    expect(expiresAt).toBe(clock.now + WINDOW_MS);

    const longEarly = async () => {
      const plan = await planMutualClose(fx.anyhedgeService, contract, 'early_maturation', BigInt(contract.startPrice));
      return setup.service.submit(contract.contractAddress, {
        side: 'long',
        kind: 'early_maturation',
        settlementPrice: contract.startPrice,
        signatureHex: binToHex(signMutualClose(plan, privateKeyOf(LONG.wif))),
      });
    };
    clock.now = expiresAt - 1;
    await expect(longEarly()).rejects.toThrow(/counterparty already signed a proposal/);
    clock.now = expiresAt;
    const replaced = await longEarly();
    expect(replaced.mutualClose?.kind).toBe('early_maturation');
    expect(replaced.mutualClose?.proposedBy).toBe('long');
    expect(replaced.mutualClose?.shortSigned).toBe(false);
    // The old proposal can no longer be completed.
    clock.now = expiresAt + WINDOW_MS;
    await expect(
      setup.service.submit(contract.contractAddress, {
        side: 'long',
        signatureHex: binToHex(signMutualClose(refundPlan, privateKeyOf(LONG.wif))),
      }),
    ).rejects.toThrow(/no open close proposal/);
    expect(setup.chain.broadcasts).toHaveLength(0);
  }, 30_000);

  it('does not broadcast when the same side signs twice, and refuses unfunded contracts', async () => {
    const setup = await fundedSetup();
    const { fx, contract } = setup;
    const plan = await planMutualClose(fx.anyhedgeService, contract, 'refund');
    const sig = binToHex(signMutualClose(plan, privateKeyOf(SHORT.wif)));
    await setup.service.submit(contract.contractAddress, { side: 'short', kind: 'refund', signatureHex: sig });
    const again = await setup.service.submit(contract.contractAddress, { side: 'short', signatureHex: sig });
    expect(again.status).toBe('funded');
    expect(setup.chain.broadcasts).toHaveLength(0);

    await fx.store.saveContract({ ...again, status: 'awaiting_funding' });
    await expect(setup.service.preview(contract.contractAddress, 'refund')).rejects.toThrow(
      /only a funded contract can be closed early/,
    );
  }, 30_000);
});
