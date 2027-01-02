import type { Transaction } from 'cashscript';
import type { AuthenticationProgramBCH, Output, AuthenticationProgramStateCommon } from '@bitauth/libauth';
import type { ContractData, ContractCreationParameters } from '../lib/index.js';
import { AnyHedgeManager } from '../lib/index.js';
export type BroadcastFunction = (transactionBuilder: Transaction) => Promise<string>;
export declare const createFakeBroadcastWithFakeLocktime: (locktime?: number | undefined) => BroadcastFunction;
export type BroadcastTransactionFunction = (transactionHex: string) => Promise<string>;
export declare const createFakeBroadcastTransaction: () => BroadcastTransactionFunction;
export declare const createSourceOutputP2PKH: (publicKeyHex: string, satoshis: bigint) => Output;
export declare const createSourceOutputP2SH32: (unlockingScriptHex: string, satoshis: bigint) => Output;
export declare const createProgramP2PKH: (transactionHex: string, publicKeyHex: string, satoshis: bigint, inputIndex?: number) => AuthenticationProgramBCH;
export declare const createProgramP2SH32: (transactionHex: string, unlockingScriptHex: string, satoshis: bigint, inputIndex?: number) => AuthenticationProgramBCH;
export declare const createSourceOutput: (manager: AnyHedgeManager, contractData: ContractData, satoshis: bigint) => Promise<Output>;
export declare const createProgram: (manager: AnyHedgeManager, contractData: ContractData, transactionHex: string, satoshis: bigint, inputIndex?: number) => Promise<AuthenticationProgramBCH>;
export declare const evaluateProgram: (program: AuthenticationProgramBCH) => {
    result: string | true;
    summary: string;
    trace: AuthenticationProgramStateCommon[];
};
export declare const programReturnsExpectedResult: (program: AuthenticationProgramBCH, expectedResult: string | true, programType?: string) => void;
export declare const meepProgram: (program: AuthenticationProgramBCH) => string;
export declare const loadDefaultContractData: (manager: AnyHedgeManager, overrides?: Partial<ContractCreationParameters>) => Promise<ContractData>;
export declare const registerDefaultContractData: (manager: AnyHedgeManager) => Promise<ContractData>;
//# sourceMappingURL=test-util.d.ts.map