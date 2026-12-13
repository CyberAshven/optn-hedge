import {
  bigIntToCompactUint,
  binToHex,
  createVirtualMachineBCH2023,
  decodeTransaction,
  encodeTransaction,
  encodeTransactionOutput,
  getDustThreshold,
  hashTransaction,
  hexToBin,
  lockingBytecodeToCashAddress,
  stringify,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import { ANYHEDGE_DUST_LIMIT, type MatchedContract } from '@optn-hedge/shared';
import type { ChainClient } from './chainClient.js';
import {
  addressToLockingBytecodeHex,
  expectedContractOutputSatoshis,
  verifyFundingTransaction,
} from './fundingVerifier.js';

/**
 * Signed P2PKH input with a compressed public key, sized for the largest
 * signature a wallet may produce: 36 outpoint + 1 script length +
 * (1 + 72 sig incl. sighash byte + 1 + 33 pubkey) + 4 sequence = 148.
 * 72 is a worst-case low-S DER ECDSA signature (71) plus the sighash byte;
 * a 65-byte Schnorr signature makes the input 141 bytes, so this never
 * underestimates. Same figure libauth uses for its dust calculation.
 */
export const P2PKH_INPUT_BYTES = 148n;
/** version (4) + locktime (4); the input/output count varints are added exactly. */
export const TX_FIXED_BYTES = 8n;
export const FUNDING_SEQUENCE_NUMBER = 0xffffffff;
export const FUNDING_TX_VERSION = 2;
export const FUNDING_TX_LOCKTIME = 0;

const P2PKH_PATTERN = /^76a914[0-9a-f]{40}88ac$/;
const TXID_PATTERN = /^[0-9a-f]{64}$/;

export type FundingSide = 'short' | 'long';

export interface FundingOutpoint {
  txid: string;
  vout: number;
}

export interface FundingInput {
  txid: string;
  vout: number;
  satoshis: bigint;
  lockingBytecodeHex: string;
}

export interface FundingParty {
  inputs: FundingInput[];
  changeAddress: string;
}

/** A WalletConnect (wc2-bch-bcr) source output: the spent output merged with its input. */
export type WcSourceOutput = Input & Output;

export interface WalletConnectSignTransactionRequest {
  transaction: string;
  sourceOutputs: WcSourceOutput[];
  broadcast: boolean;
  userPrompt: string;
}

export interface FundingSidePlan {
  inputIndexes: number[];
  inputSatoshis: bigint;
  dueSatoshis: bigint;
  /** Funding-tx miner fee this side pays, including any sub-dust change left to miners. */
  minerFeeSatoshis: bigint;
  /** 0n when the side gets no change output. */
  changeSatoshis: bigint;
  changeOutputIndex: number | null;
  walletConnectRequest: WalletConnectSignTransactionRequest;
}

export interface FundingPlan {
  contract: MatchedContract;
  premiumSatoshis: bigint;
  feeRateSatsPerByte: bigint;
  unsignedTransactionHex: string;
  transaction: TransactionCommon;
  /** Aligned with `transaction.inputs`. */
  sourceOutputs: WcSourceOutput[];
  contractOutputIndex: number;
  short: FundingSidePlan;
  long: FundingSidePlan;
}

export interface PlanFundingParams {
  contract: MatchedContract;
  /** Positive: short pays long. Negative: long pays short. */
  premiumSatoshis: bigint;
  short: FundingParty;
  long: FundingParty;
  feeRateSatsPerByte?: bigint;
}

export function outputBytes(lockingBytecode: Uint8Array): bigint {
  return (
    8n +
    BigInt(bigIntToCompactUint(BigInt(lockingBytecode.length)).length) +
    BigInt(lockingBytecode.length)
  );
}

function compactUintBytes(count: number): bigint {
  return BigInt(bigIntToCompactUint(BigInt(count)).length);
}

function outpointKey(txid: string, vout: number): string {
  return `${txid}:${vout}`;
}

function assertOutpoint(txid: string, vout: number): void {
  if (!TXID_PATTERN.test(txid)) {
    throw new Error(`Invalid funding txid "${txid}": expected 64 lowercase hex characters.`);
  }
  if (!Number.isInteger(vout) || vout < 0 || vout > 0xffffffff) {
    throw new Error(`Invalid output index ${vout} for funding outpoint ${txid}.`);
  }
}

/**
 * Looks up each outpoint on chain and returns it as a funding input. Only
 * plain-BCH P2PKH outputs that are currently unspent are accepted.
 */
export async function resolveFundingInputs(
  chain: ChainClient,
  outpoints: FundingOutpoint[],
  addressPrefix: 'bitcoincash' | 'bchtest' | 'bchreg' = 'bitcoincash',
): Promise<FundingInput[]> {
  const seen = new Set<string>();
  for (const { txid, vout } of outpoints) {
    assertOutpoint(txid, vout);
    const key = outpointKey(txid, vout);
    if (seen.has(key)) {
      throw new Error(`Duplicate funding outpoint ${key}.`);
    }
    seen.add(key);
  }

  const inputs: FundingInput[] = [];
  for (const { txid, vout } of outpoints) {
    const rawHex = await chain.getRawTransaction(txid);
    const raw = hexToBin(rawHex);
    if (hashTransaction(raw) !== txid) {
      throw new Error(`Chain returned a transaction that does not hash to ${txid}.`);
    }
    const decoded = decodeTransaction(raw);
    if (typeof decoded === 'string') {
      throw new Error(`Transaction ${txid} does not decode: ${decoded}`);
    }
    const output = decoded.outputs[vout];
    if (!output) {
      throw new Error(`Transaction ${txid} has no output ${vout}.`);
    }
    if (output.token) {
      throw new Error(
        `Outpoint ${txid}:${vout} carries a CashToken; only plain BCH outputs can fund a contract.`,
      );
    }
    const lockingBytecodeHex = binToHex(output.lockingBytecode);
    if (!P2PKH_PATTERN.test(lockingBytecodeHex)) {
      throw new Error(`Outpoint ${txid}:${vout} is not a P2PKH output.`);
    }
    const address = lockingBytecodeToCashAddress({
      prefix: addressPrefix,
      bytecode: output.lockingBytecode,
    });
    if (typeof address === 'string') {
      throw new Error(`Outpoint ${txid}:${vout} has no CashAddress: ${address}`);
    }
    const utxos = await chain.getUtxos(address.address);
    if (!utxos.some((utxo) => utxo.txid === txid && utxo.vout === vout)) {
      throw new Error(`Outpoint ${txid}:${vout} is already spent or unknown to the chain.`);
    }
    inputs.push({ txid, vout, satoshis: output.valueSatoshis, lockingBytecodeHex });
  }
  return inputs;
}

function sortedInputs(side: FundingSide, party: FundingParty): FundingInput[] {
  if (party.inputs.length === 0) {
    throw new Error(`The ${side} side has no funding inputs.`);
  }
  for (const input of party.inputs) {
    assertOutpoint(input.txid, input.vout);
    if (input.satoshis <= 0n) {
      throw new Error(`Funding input ${input.txid}:${input.vout} has no value.`);
    }
    if (!P2PKH_PATTERN.test(input.lockingBytecodeHex)) {
      throw new Error(`Funding input ${input.txid}:${input.vout} is not a P2PKH output.`);
    }
  }
  return [...party.inputs].sort((a, b) =>
    a.txid === b.txid ? a.vout - b.vout : a.txid < b.txid ? -1 : 1,
  );
}

interface SideSettlement {
  minerFeeSatoshis: bigint;
  changeSatoshis: bigint;
}

/**
 * Works out one side's funding-tx fee and change. A change output is only
 * added when it is at least the dust threshold; anything smaller goes to
 * miners on top of that side's fee.
 */
function settleSide(
  side: FundingSide,
  inputs: FundingInput[],
  dueSatoshis: bigint,
  sharedBytes: bigint,
  feeRate: bigint,
  changeLockingBytecode: Uint8Array,
): SideSettlement {
  const inputSatoshis = inputs.reduce((sum, input) => sum + input.satoshis, 0n);
  const baseBytes = BigInt(inputs.length) * P2PKH_INPUT_BYTES + sharedBytes;
  const feeWithoutChange = baseBytes * feeRate;
  const available = inputSatoshis - dueSatoshis;
  if (available < feeWithoutChange) {
    throw new Error(
      `Insufficient funds on the ${side} side: inputs total ${inputSatoshis} sats but ` +
        `${dueSatoshis + feeWithoutChange} are needed (${dueSatoshis} due + ${feeWithoutChange} miner fee); ` +
        `short by ${feeWithoutChange - available} sats.`,
    );
  }
  const feeWithChange = (baseBytes + outputBytes(changeLockingBytecode)) * feeRate;
  const change = available - feeWithChange;
  const dust = getDustThreshold({ lockingBytecode: changeLockingBytecode, valueSatoshis: 0n });
  if (change >= dust) {
    return { minerFeeSatoshis: feeWithChange, changeSatoshis: change };
  }
  return { minerFeeSatoshis: available, changeSatoshis: 0n };
}

function promptFor(contract: MatchedContract, side: FundingSide): string {
  const payload = contract.contractAddress.split(':').pop() ?? contract.contractAddress;
  return `Fund OPTN Hedge contract ${payload.slice(0, 12)}… (${side} side)`;
}

/**
 * Builds the unsigned single funding transaction both traders sign with
 * SIGHASH_ALL from their own wallets: contract output, settlement fee
 * outputs, then each side's change. Pure; nothing is fetched or broadcast.
 */
export function planFunding({
  contract,
  premiumSatoshis,
  short,
  long,
  feeRateSatsPerByte = 1n,
}: PlanFundingParams): FundingPlan {
  if (feeRateSatsPerByte < 1n) {
    throw new Error(`Fee rate must be at least 1 sat/byte, got ${feeRateSatsPerByte}.`);
  }

  const totalFeeOutputSatoshis = contract.devFeeOutputs.reduce(
    (sum, fee) => sum + BigInt(fee.satoshis),
    0n,
  );
  const shortDue = BigInt(contract.shortInputSatoshis) + totalFeeOutputSatoshis + premiumSatoshis;
  const longDue =
    BigInt(contract.longInputSatoshis) +
    BigInt(contract.minerCostInSatoshis) +
    ANYHEDGE_DUST_LIMIT -
    premiumSatoshis;
  if (shortDue <= 0n || longDue <= 0n) {
    throw new Error(
      `Premium of ${premiumSatoshis} sats leaves a side with nothing to fund ` +
        `(short due ${shortDue}, long due ${longDue}).`,
    );
  }

  const shortInputs = sortedInputs('short', short);
  const longInputs = sortedInputs('long', long);
  const seen = new Set<string>();
  for (const input of [...shortInputs, ...longInputs]) {
    const key = outpointKey(input.txid, input.vout);
    if (seen.has(key)) {
      throw new Error(`Funding outpoint ${key} is used more than once.`);
    }
    seen.add(key);
  }

  const contractOutput: Output = {
    lockingBytecode: hexToBin(addressToLockingBytecodeHex(contract.contractAddress)),
    valueSatoshis: expectedContractOutputSatoshis(contract),
  };
  const feeOutputs: Output[] = contract.devFeeOutputs.map((fee) => ({
    lockingBytecode: hexToBin(addressToLockingBytecodeHex(fee.address)),
    valueSatoshis: BigInt(fee.satoshis),
  }));
  const shortChangeBytecode = hexToBin(addressToLockingBytecodeHex(short.changeAddress));
  const longChangeBytecode = hexToBin(addressToLockingBytecodeHex(long.changeAddress));

  // The output-count varint assumes both change outputs exist, so it can only overestimate.
  const allInputs = [...shortInputs, ...longInputs];
  const maxOutputCount = 1 + feeOutputs.length + 2;
  const sharedBytes =
    TX_FIXED_BYTES +
    compactUintBytes(allInputs.length) +
    compactUintBytes(maxOutputCount) +
    outputBytes(contractOutput.lockingBytecode) +
    feeOutputs.reduce((sum, output) => sum + outputBytes(output.lockingBytecode), 0n);
  const longSharedBytes = sharedBytes / 2n;
  const shortSharedBytes = sharedBytes - longSharedBytes;

  const shortSettlement = settleSide(
    'short',
    shortInputs,
    shortDue,
    shortSharedBytes,
    feeRateSatsPerByte,
    shortChangeBytecode,
  );
  const longSettlement = settleSide(
    'long',
    longInputs,
    longDue,
    longSharedBytes,
    feeRateSatsPerByte,
    longChangeBytecode,
  );

  const outputs: Output[] = [contractOutput, ...feeOutputs];
  let shortChangeIndex: number | null = null;
  let longChangeIndex: number | null = null;
  if (shortSettlement.changeSatoshis > 0n) {
    shortChangeIndex = outputs.length;
    outputs.push({
      lockingBytecode: shortChangeBytecode,
      valueSatoshis: shortSettlement.changeSatoshis,
    });
  }
  if (longSettlement.changeSatoshis > 0n) {
    longChangeIndex = outputs.length;
    outputs.push({
      lockingBytecode: longChangeBytecode,
      valueSatoshis: longSettlement.changeSatoshis,
    });
  }

  const inputs: Input[] = allInputs.map((input) => ({
    outpointTransactionHash: hexToBin(input.txid),
    outpointIndex: input.vout,
    sequenceNumber: FUNDING_SEQUENCE_NUMBER,
    unlockingBytecode: new Uint8Array(),
  }));
  const transaction: TransactionCommon = {
    version: FUNDING_TX_VERSION,
    locktime: FUNDING_TX_LOCKTIME,
    inputs,
    outputs,
  };
  const unsignedTransactionHex = binToHex(encodeTransaction(transaction));
  const sourceOutputs: WcSourceOutput[] = allInputs.map((input, index) => ({
    ...inputs[index],
    lockingBytecode: hexToBin(input.lockingBytecodeHex),
    valueSatoshis: input.satoshis,
  }));

  const request = (side: FundingSide): WalletConnectSignTransactionRequest => ({
    transaction: unsignedTransactionHex,
    sourceOutputs: sourceOutputs.map((output) => ({
      ...output,
      outpointTransactionHash: output.outpointTransactionHash.slice(),
      unlockingBytecode: new Uint8Array(),
      lockingBytecode: output.lockingBytecode.slice(),
    })),
    broadcast: false,
    userPrompt: promptFor(contract, side),
  });
  const sumOf = (list: FundingInput[]): bigint =>
    list.reduce((sum, input) => sum + input.satoshis, 0n);

  return {
    contract,
    premiumSatoshis,
    feeRateSatsPerByte,
    unsignedTransactionHex,
    transaction,
    sourceOutputs,
    contractOutputIndex: 0,
    short: {
      inputIndexes: shortInputs.map((_, index) => index),
      inputSatoshis: sumOf(shortInputs),
      dueSatoshis: shortDue,
      minerFeeSatoshis: shortSettlement.minerFeeSatoshis,
      changeSatoshis: shortSettlement.changeSatoshis,
      changeOutputIndex: shortChangeIndex,
      walletConnectRequest: request('short'),
    },
    long: {
      inputIndexes: longInputs.map((_, index) => shortInputs.length + index),
      inputSatoshis: sumOf(longInputs),
      dueSatoshis: longDue,
      minerFeeSatoshis: longSettlement.minerFeeSatoshis,
      changeSatoshis: longSettlement.changeSatoshis,
      changeOutputIndex: longChangeIndex,
      walletConnectRequest: request('long'),
    },
  };
}

/** Serialises a request with libauth's `stringify`, as wc2-bch-bcr expects. */
export function toWalletConnectJson(request: WalletConnectSignTransactionRequest): string {
  return stringify(request);
}

function decodeSigned(plan: FundingPlan, hex: string, side: FundingSide): TransactionCommon {
  const decoded = decodeTransaction(hexToBin(hex));
  if (typeof decoded === 'string') {
    throw new Error(`The ${side}-signed funding transaction does not decode: ${decoded}`);
  }
  const planned = plan.transaction;
  if (decoded.version !== planned.version || decoded.locktime !== planned.locktime) {
    throw new Error(`The ${side}-signed funding transaction changed the version or locktime.`);
  }
  if (decoded.inputs.length !== planned.inputs.length) {
    throw new Error(
      `The ${side}-signed funding transaction has ${decoded.inputs.length} inputs; expected ${planned.inputs.length}.`,
    );
  }
  planned.inputs.forEach((input, index) => {
    const signed = decoded.inputs[index];
    if (
      binToHex(signed.outpointTransactionHash) !== binToHex(input.outpointTransactionHash) ||
      signed.outpointIndex !== input.outpointIndex ||
      signed.sequenceNumber !== input.sequenceNumber
    ) {
      throw new Error(`The ${side}-signed funding transaction changed input ${index}.`);
    }
  });
  if (decoded.outputs.length !== planned.outputs.length) {
    throw new Error(
      `The ${side}-signed funding transaction has ${decoded.outputs.length} outputs; expected ${planned.outputs.length}.`,
    );
  }
  planned.outputs.forEach((output, index) => {
    if (
      binToHex(encodeTransactionOutput(decoded.outputs[index])) !==
      binToHex(encodeTransactionOutput(output))
    ) {
      throw new Error(`The ${side}-signed funding transaction changed output ${index}.`);
    }
  });
  return decoded;
}

/**
 * Combines the two partially signed copies of the plan: each side's
 * unlocking bytecode is taken only for its own inputs. The result must pass
 * the BCH VM for every input, the contract funding check and the fee rate.
 */
export function mergeSignedFunding(
  plan: FundingPlan,
  signedShortHex: string,
  signedLongHex: string,
): { transactionHex: string; txid: string } {
  const signedBySide: Record<FundingSide, TransactionCommon> = {
    short: decodeSigned(plan, signedShortHex, 'short'),
    long: decodeSigned(plan, signedLongHex, 'long'),
  };
  const sideOf = new Map<number, FundingSide>();
  for (const index of plan.short.inputIndexes) sideOf.set(index, 'short');
  for (const index of plan.long.inputIndexes) sideOf.set(index, 'long');

  const inputs: Input[] = plan.transaction.inputs.map((input, index) => {
    const side = sideOf.get(index);
    if (!side) throw new Error(`Funding input ${index} belongs to neither side.`);
    const unlockingBytecode = signedBySide[side].inputs[index].unlockingBytecode;
    if (unlockingBytecode.length === 0) {
      throw new Error(`The ${side} side left funding input ${index} unsigned.`);
    }
    return { ...input, unlockingBytecode };
  });
  const transaction: TransactionCommon = { ...plan.transaction, inputs };

  const sourceOutputs: Output[] = plan.sourceOutputs.map((output) => ({
    lockingBytecode: output.lockingBytecode,
    valueSatoshis: output.valueSatoshis,
  }));
  const verified = createVirtualMachineBCH2023().verify({ transaction, sourceOutputs });
  if (verified !== true) {
    throw new Error(`Merged funding transaction fails verification: ${verified}`);
  }

  const encoded = encodeTransaction(transaction);
  const transactionHex = binToHex(encoded);
  const funding = verifyFundingTransaction(transactionHex, plan.contract);
  if (!funding.ok) {
    throw new Error(`Merged funding transaction does not fund the contract: ${funding.reason}`);
  }

  const inputTotal = sourceOutputs.reduce((sum, output) => sum + output.valueSatoshis, 0n);
  const outputTotal = transaction.outputs.reduce((sum, output) => sum + output.valueSatoshis, 0n);
  const minerFee = inputTotal - outputTotal;
  const requiredFee = BigInt(encoded.length) * plan.feeRateSatsPerByte;
  if (minerFee < requiredFee) {
    throw new Error(
      `Merged funding transaction pays ${minerFee} sats in fees; ${encoded.length} bytes at ` +
        `${plan.feeRateSatsPerByte} sat/byte need at least ${requiredFee}.`,
    );
  }

  return { transactionHex, txid: hashTransaction(encoded) };
}
