import {
  binToHex,
  decodeTransaction,
  encodeTransaction,
  hexToBin,
  stringify,
  type TransactionCommon,
} from '@bitauth/libauth';
import {
  PROOF_LOCKTIME,
  buildProofTransaction,
  cancelSigningDigest,
  type ProofCoin,
} from '@optn-hedge/shared';
import { describe, expect, it } from 'vitest';
import { addressToLockingBytecodeHex } from '../services/fundingVerifier.js';
import { authorize } from '../services/proofs.js';
import { FakeChain, makeTestIdentity, walletSignTransaction } from './fixtures.js';

const IDENTITY = makeTestIdentity(41);
const SECOND_KEY = makeTestIdentity(42);
const STRANGER = makeTestIdentity(43);
const DIGEST = cancelSigningDigest('ord-proof');

function coinsFor(chain: FakeChain, identity: ReturnType<typeof makeTestIdentity>, amounts: bigint[], salt: number): ProofCoin[] {
  return chain.fund(identity.address, amounts, salt).map((outpoint, index) => {
    const [txid, vout] = outpoint.split(':');
    return {
      txid,
      vout: Number(vout),
      satoshis: amounts[index],
      lockingBytecode: hexToBin(addressToLockingBytecodeHex(identity.address)),
    };
  });
}

/** Builds a proof, lets `mutate` edit the unsigned tx, then signs with each key like a wallet would. */
function signedProof(
  coins: ProofCoin[],
  signers: Array<ReturnType<typeof makeTestIdentity>>,
  options: {
    digest?: Uint8Array;
    change?: string;
    mutate?: (tx: TransactionCommon) => TransactionCommon;
    sighashType?: number;
  } = {},
): string {
  const template = buildProofTransaction({
    coins,
    digest: options.digest ?? DIGEST,
    changeLockingBytecode: hexToBin(addressToLockingBytecodeHex(options.change ?? IDENTITY.address)),
  });
  let transaction = options.mutate ? options.mutate(template.transaction) : template.transaction;
  for (const signer of signers) {
    const request = stringify({
      transaction: binToHex(encodeTransaction(transaction)),
      sourceOutputs: template.sourceOutputs.map((so, index) => ({ ...so, ...transaction.inputs[index] })),
    });
    const signed = decodeTransaction(hexToBin(walletSignTransaction(request, signer.wif, options.sighashType)));
    if (typeof signed === 'string') throw new Error(signed);
    transaction = signed;
  }
  return `proof:${binToHex(encodeTransaction(transaction))}`;
}

async function check(chain: FakeChain, signature: string, digest = DIGEST) {
  return authorize({
    digest,
    publicKeyHex: IDENTITY.publicKeyHex,
    signature,
    chain,
    addressPrefix: 'bitcoincash',
  });
}

describe('proof transactions (WizardConnect sign-in)', () => {
  it('accepts a proof spending coins on two keys of one wallet and returns the proven outpoints', async () => {
    const chain = new FakeChain();
    const coins = [
      ...coinsFor(chain, IDENTITY, [50_000n], 1),
      ...coinsFor(chain, SECOND_KEY, [70_000n], 2),
    ];
    const result = await check(chain, signedProof(coins, [IDENTITY, SECOND_KEY]));
    expect(result).toEqual({
      ok: true,
      kind: 'proof',
      outpoints: coins.map((c) => `${c.txid}:${c.vout}`),
    });
    const tx = decodeTransaction(hexToBin(signedProof(coins, [IDENTITY, SECOND_KEY]).slice(6)));
    if (typeof tx === 'string') throw new Error(tx);
    expect(tx.locktime).toBe(PROOF_LOCKTIME);
  });

  it('rejects a proof over a different digest', async () => {
    const chain = new FakeChain();
    const coins = coinsFor(chain, IDENTITY, [50_000n], 1);
    const result = await check(chain, signedProof(coins, [IDENTITY], { digest: cancelSigningDigest('other') }));
    expect(result).toMatchObject({ ok: false, reason: expect.stringMatching(/does not commit/) });
  });

  it('rejects locktime one second before 2100-01-01 and a final sequence', async () => {
    const chain = new FakeChain();
    const coins = coinsFor(chain, IDENTITY, [50_000n], 1);
    const early = signedProof(coins, [IDENTITY], { mutate: (tx) => ({ ...tx, locktime: PROOF_LOCKTIME - 1 }) });
    expect(await check(chain, early)).toMatchObject({ ok: false, reason: expect.stringMatching(/locktime/) });
    const final = signedProof(coins, [IDENTITY], {
      mutate: (tx) => ({ ...tx, inputs: tx.inputs.map((i) => ({ ...i, sequenceNumber: 0xffffffff })) }),
    });
    expect(await check(chain, final)).toMatchObject({ ok: false, reason: expect.stringMatching(/non-final/) });
  });

  it('rejects change to another address and an extra output', async () => {
    const chain = new FakeChain();
    const coins = coinsFor(chain, IDENTITY, [50_000n], 1);
    const elsewhere = signedProof(coins, [IDENTITY], { change: STRANGER.address });
    expect(await check(chain, elsewhere)).toMatchObject({ ok: false, reason: expect.stringMatching(/change/) });
    const extra = signedProof(coins, [IDENTITY], {
      mutate: (tx) => ({ ...tx, outputs: [...tx.outputs, { ...tx.outputs[1], valueSatoshis: 600n }] }),
    });
    expect(await check(chain, extra)).toMatchObject({ ok: false, reason: expect.stringMatching(/at most two/) });
  });

  it('rejects a proof whose first coin is not the identity key', async () => {
    const chain = new FakeChain();
    const coins = [
      ...coinsFor(chain, SECOND_KEY, [70_000n], 2),
      ...coinsFor(chain, IDENTITY, [50_000n], 1),
    ];
    const result = await check(chain, signedProof(coins, [IDENTITY, SECOND_KEY]));
    expect(result).toMatchObject({ ok: false, reason: expect.stringMatching(/first coin/) });
  });

  it('rejects ANYONECANPAY signatures, which do not commit to the digest output', async () => {
    const chain = new FakeChain();
    const coins = coinsFor(chain, IDENTITY, [50_000n], 1);
    const anyoneCanPay = signedProof(coins, [IDENTITY], { sighashType: 0xc1 });
    expect(await check(chain, anyoneCanPay)).toMatchObject({
      ok: false,
      reason: expect.stringMatching(/SIGHASH_ALL/),
    });
  });

  it('rejects an unsigned coin and a spent coin', async () => {
    const chain = new FakeChain();
    const coins = [
      ...coinsFor(chain, IDENTITY, [50_000n], 1),
      ...coinsFor(chain, SECOND_KEY, [70_000n], 2),
    ];
    const onlyIdentity = signedProof(coins, [IDENTITY]);
    expect(await check(chain, onlyIdentity)).toMatchObject({ ok: false });

    const spent = signedProof(coins.slice(0, 1), [IDENTITY]);
    chain.utxos.set(IDENTITY.address, []);
    expect(await check(chain, spent)).toMatchObject({ ok: false, reason: expect.stringMatching(/unspent|spent/i) });
  });
});
