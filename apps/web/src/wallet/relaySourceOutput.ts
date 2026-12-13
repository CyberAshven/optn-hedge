import { binToHex } from '@bitauth/libauth';

interface ContractInfo {
  redeemScript?: Uint8Array | string;
  artifact?: { contractName?: string };
  abiFunction?: unknown;
}

/**
 * The `contract` field of a source output in relay form. WizardConnect's
 * `sourceOutputToRelay` drops it, but wallets need it to sign a contract input:
 * Selene only signs one whose source output names the contract
 * (`artifact.contractName`) and carries the `redeemScript` it signs over.
 * Returns an empty object for ordinary (P2PKH) source outputs.
 */
export function relayContractFields(sourceOutput: Record<string, unknown>): { contract?: Record<string, unknown> } {
  const contract = sourceOutput.contract as ContractInfo | undefined;
  if (!contract) return {};
  const { redeemScript, artifact, abiFunction } = contract;
  return {
    contract: {
      ...(redeemScript !== undefined && {
        redeemScript: typeof redeemScript === 'string' ? redeemScript : binToHex(redeemScript),
      }),
      ...(artifact !== undefined && { artifact }),
      ...(abiFunction !== undefined && { abiFunction }),
    },
  };
}
