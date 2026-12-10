import {
  binToHex,
  cashAddressToLockingBytecode,
  decodeTransaction,
  hexToBin,
} from '@bitauth/libauth';
import { expectedContractOutputSatoshis, type MatchedContract } from '@optn-hedge/shared';

export { expectedContractOutputSatoshis };

export function addressToLockingBytecodeHex(address: string): string {
  const result = cashAddressToLockingBytecode(address);
  if (typeof result === 'string') {
    throw new Error(`Invalid CashAddress ${address}: ${result}`);
  }
  return binToHex(result.bytecode);
}

export type FundingVerification =
  | { ok: true; fundingOutputIndex: number; fundingSatoshis: bigint }
  | { ok: false; reason: string };

/**
 * Checks a raw funding transaction against a compiled contract:
 * exactly one output pays the contract's P2SH32 locking bytecode the exact
 * expected amount, and every settlement fee output is present with at least
 * its agreed value. Each tx output can satisfy at most one fee requirement.
 */
export function verifyFundingTransaction(
  transactionHex: string,
  contract: MatchedContract,
): FundingVerification {
  const decoded = decodeTransaction(hexToBin(transactionHex));
  if (typeof decoded === 'string') {
    return { ok: false, reason: `Funding transaction does not decode: ${decoded}` };
  }

  const contractBytecode = addressToLockingBytecodeHex(contract.contractAddress);
  const expected = expectedContractOutputSatoshis(contract);
  const outputs = decoded.outputs.map((output) => ({
    bytecode: binToHex(output.lockingBytecode),
    satoshis: output.valueSatoshis,
  }));

  const contractOutputs = outputs
    .map((output, index) => ({ ...output, index }))
    .filter((output) => output.bytecode === contractBytecode);
  if (contractOutputs.length !== 1) {
    return {
      ok: false,
      reason: `Expected exactly one contract output, found ${contractOutputs.length}.`,
    };
  }
  const contractOutput = contractOutputs[0];
  if (contractOutput.satoshis !== expected) {
    return {
      ok: false,
      reason: `Contract output is ${contractOutput.satoshis} sats; expected exactly ${expected}.`,
    };
  }

  const used = new Set<number>([contractOutput.index]);
  for (const fee of contract.devFeeOutputs) {
    const feeBytecode = addressToLockingBytecodeHex(fee.address);
    const required = BigInt(fee.satoshis);
    const matchIndex = outputs.findIndex(
      (output, index) =>
        !used.has(index) &&
        output.bytecode === feeBytecode &&
        output.satoshis >= required,
    );
    if (matchIndex === -1) {
      return {
        ok: false,
        reason: `Missing settlement fee output ${fee.id} of at least ${required} sats.`,
      };
    }
    used.add(matchIndex);
  }

  return {
    ok: true,
    fundingOutputIndex: contractOutput.index,
    fundingSatoshis: contractOutput.satoshis,
  };
}
