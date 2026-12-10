import {
  encodeDataPush,
  flattenBinArray,
  hexToBin,
  utf8ToBin,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';

/**
 * Proof-of-key transaction for wallets that can only sign transactions
 * (WizardConnect). The wallet signs a tx spending the given coins to an
 * OP_RETURN that commits to a 32-byte digest, with change back to the
 * signer's own address. Locktime 2100-01-01 with non-final sequences makes
 * it unminable; even if it were mined, the value returns to the same address.
 * Same construction as the `wc-tx` proof used by Paytaca/Selene integrations.
 */
export const PROOF_LOCKTIME = 4_102_444_800;
export const PROOF_SEQUENCE = 0xfffffffe;
export const PROOF_TAG = 'OPTN-HEDGE-PROOF';
/** Prefix of the signature string that carries a proof tx: `proof:<tx hex>`. */
export const PROOF_SIGNATURE_PREFIX = 'proof:';
const P2PKH_INPUT_BYTES = 148n;
const P2PKH_OUTPUT_BYTES = 34n;
const P2PKH_DUST = 546n;

export function proofOpReturnBytecode(digest: Uint8Array): Uint8Array {
  if (digest.length !== 32) throw new Error('Proof digest must be 32 bytes.');
  return flattenBinArray([
    Uint8Array.of(0x6a),
    encodeDataPush(utf8ToBin(PROOF_TAG)),
    encodeDataPush(digest),
  ]);
}

export interface ProofCoin {
  txid: string;
  vout: number;
  satoshis: bigint;
  lockingBytecode: Uint8Array;
}

export interface ProofTransactionTemplate {
  transaction: TransactionCommon;
  /** Aligned with transaction.inputs; unlocking bytecode empty = "wallet, sign this". */
  sourceOutputs: Array<Input & Output>;
}

/** Builds the unsigned proof tx; the first coin must belong to the identity key. */
export function buildProofTransaction(args: {
  coins: ReadonlyArray<ProofCoin>;
  digest: Uint8Array;
  changeLockingBytecode: Uint8Array;
}): ProofTransactionTemplate {
  if (args.coins.length === 0) throw new Error('A proof needs at least one coin.');
  const opReturn = proofOpReturnBytecode(args.digest);
  const total = args.coins.reduce((sum, coin) => sum + coin.satoshis, 0n);
  const bytes =
    10n +
    P2PKH_INPUT_BYTES * BigInt(args.coins.length) +
    BigInt(9 + opReturn.length) +
    P2PKH_OUTPUT_BYTES;
  const change = total - bytes;

  const inputs: Input[] = args.coins.map((coin) => ({
    outpointTransactionHash: hexToBin(coin.txid),
    outpointIndex: coin.vout,
    sequenceNumber: PROOF_SEQUENCE,
    unlockingBytecode: new Uint8Array(),
  }));
  const outputs: Output[] = [{ lockingBytecode: opReturn, valueSatoshis: 0n }];
  if (change >= P2PKH_DUST) {
    outputs.push({ lockingBytecode: args.changeLockingBytecode, valueSatoshis: change });
  }
  return {
    transaction: { version: 2, locktime: PROOF_LOCKTIME, inputs, outputs },
    sourceOutputs: args.coins.map((coin, index) => ({
      ...inputs[index],
      lockingBytecode: coin.lockingBytecode,
      valueSatoshis: coin.satoshis,
    })),
  };
}
