import type { Output, TransactionCommon } from '@bitauth/libauth';
// libauth 3.0.0 stops at the 2023 rules; the offer covenant needs the limits active since May 2025.
import { createVirtualMachineBch2026 } from 'libauth-vm';

let vm: ReturnType<typeof createVirtualMachineBch2026> | null = null;

/** Verifies every input with the current mainnet rules and relay policy; true, or what failed. */
export function verifyTransaction(
  transaction: TransactionCommon,
  sourceOutputs: ReadonlyArray<Output>,
): true | string {
  vm ??= createVirtualMachineBch2026(true);
  return vm.verify({ transaction, sourceOutputs: [...sourceOutputs] });
}
