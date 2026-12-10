import {
  binToHex,
  createVirtualMachineBCH2023,
  decodeTransaction,
  hexToBin,
} from '@bitauth/libauth';
import {
  PROOF_LOCKTIME,
  PROOF_SIGNATURE_PREFIX,
  proofOpReturnBytecode,
} from '@optn-hedge/shared';
import type { ChainClient } from './chainClient.js';
import { resolveFundingInputs } from './fundingCoordinator.js';
import { p2pkhLockingBytecodeHex } from './p2pkh.js';
import { verifyDigestSignature } from './signatures.js';

const MAX_PROOF_INPUTS = 20;
/** SIGHASH_ALL|FORKID, optionally with SIGHASH_UTXOS: both commit to every input and output. */
const ACCEPTED_SIGHASH_TYPES = new Set([0x41, 0x61]);

export type Authorization =
  | { ok: true; kind: 'signature' }
  | { ok: true; kind: 'proof'; outpoints: string[] }
  | { ok: false; reason: string };

/** Sighash byte of a P2PKH unlocking script: <sig+type> <pubkey>. */
function p2pkhSighashType(unlocking: Uint8Array): number | null {
  const sigLength = unlocking[0];
  if (sigLength === undefined || sigLength < 9 || sigLength > 73) return null;
  return unlocking[sigLength] ?? null;
}

/**
 * Checks a proof tx (see packages/shared/src/proof.ts) against the coins it
 * spends: every input signed with SIGHASH_ALL and valid in the BCH VM, the
 * first coin and any change locked to the identity key, unminable locktime,
 * and an OP_RETURN committing to `digest`.
 */
export function verifyProofTransaction(args: {
  proofHex: string;
  digest: Uint8Array;
  identityPublicKeyHex: string;
  sourceOutputs: ReadonlyArray<{ lockingBytecode: Uint8Array; valueSatoshis: bigint }>;
}): true | string {
  const transaction = decodeTransaction(hexToBin(args.proofHex));
  if (typeof transaction === 'string') return `proof tx does not decode: ${transaction}`;
  const identityLock = p2pkhLockingBytecodeHex(args.identityPublicKeyHex);
  if (transaction.inputs.length === 0 || transaction.inputs.length > MAX_PROOF_INPUTS) {
    return `proof tx must spend 1-${MAX_PROOF_INPUTS} coins`;
  }
  if (args.sourceOutputs.length !== transaction.inputs.length) return 'source outputs do not match inputs';
  if (transaction.locktime < PROOF_LOCKTIME) return 'proof tx locktime is before 2100-01-01';
  if (transaction.inputs.some((input) => input.sequenceNumber === 0xffffffff)) {
    return 'proof tx inputs must have non-final sequence numbers';
  }
  if (binToHex(args.sourceOutputs[0].lockingBytecode) !== identityLock) {
    return 'the first coin is not locked to the identity key';
  }
  const [commitment, change, ...extra] = transaction.outputs;
  if (extra.length > 0) return 'proof tx may have at most two outputs';
  if (!commitment || binToHex(commitment.lockingBytecode) !== binToHex(proofOpReturnBytecode(args.digest))) {
    return 'proof tx does not commit to this digest';
  }
  if (change && binToHex(change.lockingBytecode) !== identityLock) {
    return 'proof tx change must go back to the identity key';
  }
  for (const [index, input] of transaction.inputs.entries()) {
    const type = p2pkhSighashType(input.unlockingBytecode);
    if (type === null || !ACCEPTED_SIGHASH_TYPES.has(type)) {
      return `input ${index} is not signed with SIGHASH_ALL`;
    }
  }
  const verified = createVirtualMachineBCH2023().verify({
    transaction,
    sourceOutputs: args.sourceOutputs.map((output, index) => ({
      ...transaction.inputs[index],
      ...output,
    })),
  });
  return verified === true ? true : `proof tx signatures do not verify: ${verified}`;
}

/**
 * Authorises an action by `publicKeyHex` over `digest`. Accepts a direct
 * signature (see verifyDigestSignature) or `proof:<tx hex>`, in which case the
 * proof's coins are looked up on chain and returned as proven outpoints.
 */
export async function authorize(args: {
  digest: Uint8Array;
  publicKeyHex: string;
  signature: string;
  chain: ChainClient | null;
  addressPrefix: 'bitcoincash' | 'bchtest';
}): Promise<Authorization> {
  const signature = args.signature.trim();
  if (!signature.startsWith(PROOF_SIGNATURE_PREFIX)) {
    return verifyDigestSignature(args.digest, args.publicKeyHex, signature)
      ? { ok: true, kind: 'signature' }
      : { ok: false, reason: 'signature does not verify' };
  }
  if (!args.chain) return { ok: false, reason: 'proof transactions need chain access' };
  const proofHex = signature.slice(PROOF_SIGNATURE_PREFIX.length).toLowerCase();
  if (!/^[0-9a-f]+$/.test(proofHex)) return { ok: false, reason: 'proof is not hex' };
  const transaction = decodeTransaction(hexToBin(proofHex));
  if (typeof transaction === 'string') return { ok: false, reason: 'proof tx does not decode' };
  const outpoints = transaction.inputs.map(
    (input) => `${binToHex(input.outpointTransactionHash)}:${input.outpointIndex}`,
  );
  let coins;
  try {
    coins = await resolveFundingInputs(
      args.chain,
      transaction.inputs.map((input) => ({
        txid: binToHex(input.outpointTransactionHash),
        vout: input.outpointIndex,
      })),
      args.addressPrefix,
    );
  } catch (error) {
    return { ok: false, reason: error instanceof Error ? error.message : String(error) };
  }
  const result = verifyProofTransaction({
    proofHex,
    digest: args.digest,
    identityPublicKeyHex: args.publicKeyHex,
    sourceOutputs: coins.map((coin) => ({
      lockingBytecode: hexToBin(coin.lockingBytecodeHex),
      valueSatoshis: coin.satoshis,
    })),
  });
  return result === true ? { ok: true, kind: 'proof', outpoints } : { ok: false, reason: result };
}
