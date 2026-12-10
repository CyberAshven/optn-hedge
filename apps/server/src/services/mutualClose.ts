import {
  OpcodesBCH,
  SigningSerializationFlag,
  binToHex,
  cashAddressToLockingBytecode,
  createVirtualMachineBCH2023,
  decodeAuthenticationInstructions,
  decodeTransaction,
  encodeDataPush,
  encodeTransaction,
  flattenBinArray,
  generateSigningSerializationBCH,
  hash256,
  hexToBin,
  secp256k1,
  stringify,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import type { ContractSide, MatchedContract, MutualCloseKind } from '@optn-hedge/shared';
import type { AnyHedgeService } from './anyhedgeService.js';

/** AnyHedge dust limit: every covenant payout output must hold at least this much. */
export const ANYHEDGE_DUST_LIMIT = 1332n;
const CLOSE_TX_VERSION = 2;
const CLOSE_TX_LOCKTIME = 0;
const CLOSE_SEQUENCE_NUMBER = 0;
const SCHNORR_SIGNATURE_BYTES = 64;

const SIGHASH_ALL_FORKID = SigningSerializationFlag.allOutputs | SigningSerializationFlag.forkId;
const SIGHASH_ALL_UTXOS_FORKID = SIGHASH_ALL_FORKID | SigningSerializationFlag.utxos;
/** Sighash types a mutual-close signature may use; both cover every input and output. */
export const ACCEPTED_SIGHASH_TYPES: readonly number[] = [SIGHASH_ALL_FORKID, SIGHASH_ALL_UTXOS_FORKID];

/** Placeholder a wc2-bch-bcr wallet replaces with its signature for a `sig` ABI argument. */
const SIGNATURE_PLACEHOLDER = new Uint8Array(SCHNORR_SIGNATURE_BYTES + 1);

/** The covenant's `mutualRedeem(sig short, sig long)` function, as wallets see it. */
const MUTUAL_REDEEM_ABI = {
  name: 'mutualRedeem',
  inputs: [
    { name: 'shortMutualRedeemSignature', type: 'sig' },
    { name: 'longMutualRedeemSignature', type: 'sig' },
  ],
} as const;

export interface MutualCloseOutput {
  address: string;
  satoshis: bigint;
}

export interface MutualClosePlan {
  kind: MutualCloseKind;
  settlementPrice?: bigint;
  shortPayoutSatoshis: bigint;
  longPayoutSatoshis: bigint;
  redeemScript: Uint8Array;
  sourceOutput: Output;
  transaction: TransactionCommon;
  unsignedTransactionHex: string;
  /** libauth `stringify` JSON of the bch_signTransaction params for each side. */
  walletConnectRequests: { short: string; long: string };
}

function requireFunding(contract: MatchedContract): {
  txid: string;
  vout: number;
  satoshis: bigint;
} {
  if (!contract.fundingTxId || contract.fundingOutputIndex === undefined || !contract.fundingSatoshis) {
    throw new Error('Contract has no verified funding to close.');
  }
  return {
    txid: contract.fundingTxId,
    vout: contract.fundingOutputIndex,
    satoshis: BigInt(contract.fundingSatoshis),
  };
}

function lockingBytecodeOf(address: string): Uint8Array {
  const result = cashAddressToLockingBytecode(address);
  if (typeof result === 'string') throw new Error(`Invalid address ${address}: ${result}`);
  return result.bytecode;
}

/** Unlocking bytecode for mutualRedeem: `<longSig> <shortSig> OP_0 <redeemScript>`. */
function mutualRedeemUnlocking(
  shortSignature: Uint8Array,
  longSignature: Uint8Array,
  redeemScript: Uint8Array,
): Uint8Array {
  return flattenBinArray([
    encodeDataPush(longSignature),
    encodeDataPush(shortSignature),
    Uint8Array.of(OpcodesBCH.OP_0),
    encodeDataPush(redeemScript),
  ]);
}

/**
 * Payouts for a mutual close, using the library's own rules so the result is
 * what `signMutualEarlyMaturation` / `signMutualRefund` would sign.
 */
async function closePayouts(
  anyhedge: AnyHedgeService,
  contract: MatchedContract,
  kind: MutualCloseKind,
  fundingSatoshis: bigint,
  settlementPrice?: bigint,
): Promise<{ short: bigint; long: bigint }> {
  if (kind === 'refund') {
    const max = (value: bigint): bigint => (value > ANYHEDGE_DUST_LIMIT ? value : ANYHEDGE_DUST_LIMIT);
    return { short: max(BigInt(contract.shortInputSatoshis)), long: max(BigInt(contract.longInputSatoshis)) };
  }
  if (settlementPrice === undefined) {
    throw new Error('An early close needs a settlement price.');
  }
  if (
    settlementPrice < BigInt(contract.lowLiquidationPrice) ||
    settlementPrice > BigInt(contract.highLiquidationPrice)
  ) {
    throw new Error(
      `Settlement price ${settlementPrice} is outside the contract's liquidation bounds ` +
        `(${contract.lowLiquidationPrice}..${contract.highLiquidationPrice}).`,
    );
  }
  const outcome = await anyhedge.manager.calculateSettlementOutcome(
    anyhedge.contractParametersFor(contract),
    fundingSatoshis,
    settlementPrice,
  );
  return { short: outcome.shortPayoutSatsSafe, long: outcome.longPayoutSatsSafe };
}

/** Builds the one transaction both parties sign to close the contract early. */
export async function planMutualClose(
  anyhedge: AnyHedgeService,
  contract: MatchedContract,
  kind: MutualCloseKind,
  settlementPrice?: bigint,
): Promise<MutualClosePlan> {
  if (!contract.enableMutualRedemption) {
    throw new Error('Mutual redemption is disabled for this contract.');
  }
  const funding = requireFunding(contract);
  const payouts = await closePayouts(anyhedge, contract, kind, funding.satoshis, settlementPrice);
  if (payouts.short < ANYHEDGE_DUST_LIMIT || payouts.long < ANYHEDGE_DUST_LIMIT) {
    throw new Error(`Each payout must be at least ${ANYHEDGE_DUST_LIMIT} sats.`);
  }
  if (payouts.short + payouts.long >= funding.satoshis) {
    throw new Error('Payouts leave nothing for the miner fee.');
  }

  const compiled = await anyhedge.manager.compileContract(anyhedge.contractParametersFor(contract));
  const redeemScript = hexToBin(compiled.bytecode);
  const contractLocking = lockingBytecodeOf(contract.contractAddress);
  if (binToHex(lockingBytecodeOf(compiled.address)) !== binToHex(contractLocking)) {
    throw new Error('Compiled contract does not match the stored contract address.');
  }

  const sourceOutput: Output = { lockingBytecode: contractLocking, valueSatoshis: funding.satoshis };
  const input: Input = {
    outpointTransactionHash: hexToBin(funding.txid),
    outpointIndex: funding.vout,
    sequenceNumber: CLOSE_SEQUENCE_NUMBER,
    unlockingBytecode: new Uint8Array(),
  };
  const transaction: TransactionCommon = {
    version: CLOSE_TX_VERSION,
    locktime: CLOSE_TX_LOCKTIME,
    inputs: [input],
    outputs: [
      { lockingBytecode: lockingBytecodeOf(contract.shortPayoutAddress), valueSatoshis: payouts.short },
      { lockingBytecode: lockingBytecodeOf(contract.longPayoutAddress), valueSatoshis: payouts.long },
    ],
  };
  const unsignedTransactionHex = binToHex(encodeTransaction(transaction));

  // Wallets fill the 65-byte placeholders of the `sig` arguments they hold the key for.
  const placeholderUnlocking = mutualRedeemUnlocking(SIGNATURE_PLACEHOLDER, SIGNATURE_PLACEHOLDER, redeemScript);
  const request = (side: ContractSide): string => {
    const what =
      kind === 'refund'
        ? 'refund both sides'
        : `settle early at ${Number(settlementPrice) / 100} ${contract.unitCode}`;
    const mine = side === 'short' ? payouts.short : payouts.long;
    return stringify({
      transaction: binToHex(
        encodeTransaction({ ...transaction, inputs: [{ ...input, unlockingBytecode: placeholderUnlocking }] }),
      ),
      sourceOutputs: [
        {
          ...input,
          unlockingBytecode: placeholderUnlocking,
          lockingBytecode: contractLocking,
          valueSatoshis: funding.satoshis,
          contract: {
            abiFunction: MUTUAL_REDEEM_ABI,
            redeemScript,
            artifact: { contractName: 'AnyHedge v0.12' },
          },
        },
      ],
      broadcast: false,
      userPrompt: `OPTN Hedge: close contract early (${what}); you receive ${mine} sats`,
    });
  };

  return {
    kind,
    settlementPrice: kind === 'early_maturation' ? settlementPrice : undefined,
    shortPayoutSatoshis: payouts.short,
    longPayoutSatoshis: payouts.long,
    redeemScript,
    sourceOutput,
    transaction,
    unsignedTransactionHex,
    walletConnectRequests: { short: request('short'), long: request('long') },
  };
}

/** The message hash a signature with this sighash type must sign. */
function closeSighash(plan: MutualClosePlan, sighashType: number): Uint8Array {
  const serialization = generateSigningSerializationBCH(
    { inputIndex: 0, sourceOutputs: [plan.sourceOutput], transaction: plan.transaction },
    {
      coveredBytecode: plan.redeemScript,
      signingSerializationType: Uint8Array.of(sighashType),
    },
  );
  return hash256(serialization);
}

/** True when `signature` (64-byte Schnorr + sighash byte) signs the close tx for `publicKeyHex`. */
export function verifyCloseSignature(
  plan: MutualClosePlan,
  signature: Uint8Array,
  publicKeyHex: string,
): boolean {
  if (signature.length !== SCHNORR_SIGNATURE_BYTES + 1) return false;
  const sighashType = signature[SCHNORR_SIGNATURE_BYTES];
  if (!ACCEPTED_SIGHASH_TYPES.includes(sighashType)) return false;
  return secp256k1.verifySignatureSchnorr(
    signature.slice(0, SCHNORR_SIGNATURE_BYTES),
    hexToBin(publicKeyHex),
    closeSighash(plan, sighashType),
  );
}

/**
 * Finds `publicKeyHex`'s signature in a wallet-signed close tx. The tx must be
 * the planned tx (only input 0's unlocking bytecode may differ); any 65-byte
 * push in that unlocking bytecode that verifies for the key is taken.
 */
export function extractWalletSignature(
  plan: MutualClosePlan,
  signedTransactionHex: string,
  publicKeyHex: string,
): Uint8Array {
  const signed = decodeTransaction(hexToBin(signedTransactionHex.trim()));
  if (typeof signed === 'string') throw new Error(`Invalid signed transaction: ${signed}`);
  if (signed.inputs.length !== 1) throw new Error('Signed transaction must have exactly one input.');
  const stripped = encodeTransaction({
    ...signed,
    inputs: [{ ...signed.inputs[0], unlockingBytecode: new Uint8Array() }],
  });
  if (binToHex(stripped) !== plan.unsignedTransactionHex) {
    throw new Error('Signed transaction differs from the proposed close transaction.');
  }
  for (const instruction of decodeAuthenticationInstructions(signed.inputs[0].unlockingBytecode)) {
    const data = 'data' in instruction ? instruction.data : undefined;
    if (data && data.length === SCHNORR_SIGNATURE_BYTES + 1 && verifyCloseSignature(plan, data, publicKeyHex)) {
      return data;
    }
  }
  throw new Error('No valid signature for this side was found in the signed transaction.');
}

/** Signs the close tx with a raw private key (CLI and tests); SIGHASH_ALL|FORKID. */
export function signMutualClose(plan: MutualClosePlan, privateKey: Uint8Array): Uint8Array {
  const signature = secp256k1.signMessageHashSchnorr(privateKey, closeSighash(plan, SIGHASH_ALL_FORKID));
  if (typeof signature === 'string') throw new Error(signature);
  return flattenBinArray([signature, Uint8Array.of(SIGHASH_ALL_FORKID)]);
}

/** Assembles the final close tx and proves it with the BCH VM before returning its hex. */
export function assembleMutualClose(
  plan: MutualClosePlan,
  shortSignature: Uint8Array,
  longSignature: Uint8Array,
): string {
  const transaction: TransactionCommon = {
    ...plan.transaction,
    inputs: [
      {
        ...plan.transaction.inputs[0],
        unlockingBytecode: mutualRedeemUnlocking(shortSignature, longSignature, plan.redeemScript),
      },
    ],
  };
  const verified = createVirtualMachineBCH2023().verify({ transaction, sourceOutputs: [plan.sourceOutput] });
  if (verified !== true) {
    throw new Error(`Close transaction failed script verification: ${verified}`);
  }
  return binToHex(encodeTransaction(transaction));
}
