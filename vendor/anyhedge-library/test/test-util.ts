import type { Transaction } from 'cashscript';
import type { AuthenticationProgramBCH, Output, Transaction as LibauthTransaction, AuthenticationProgramStateCommon } from '@bitauth/libauth';
import { hexToBin, binToHex, encodeTransaction, decodeTransactionUnsafe, createVirtualMachineBCH, decodeTransaction, summarizeDebugTrace, stringifyDebugTraceSummary, encodeLockingBytecodeP2pkh, encodeLockingBytecodeP2sh32, hash160, hash256 } from '@bitauth/libauth';
import type { ContractData, ContractCreationParameters, ContractRegistrationParameters } from '../lib/index.js';
import { AnyHedgeManager } from '../lib/index.js';
import { VM_1_AS_TRUE } from '../lib/constants.js';
import { addressToLockScript } from '../lib/util/bitcoincash-util.js';
import { TAKER_SIDE, MAKER_SIDE, DEFAULT_NOMINAL_UNITS, DEFAULT_HIGH_LIQUIDATION_PRICE_MULTIPLIER, DEFAULT_START_PRICE, SHORT_ADDRESS, LONG_ADDRESS, SHORT_PUBKEY, LONG_PUBKEY, ORACLE_PUBKEY, ORACLE_WIF, START_TIMESTAMP, DEFAULT_VOLATILITY_PROTECTION, DEFAULT_DURATION } from './fixture/constants.js';

// Import utility function to handle oracle data.
import { OracleData } from '@generalprotocols/price-oracle';

// Create a fake version of the contract.broadcast() function that sets the transaction's
// locktime to a specific value and returns the built transaction
export type BroadcastFunction = (transactionBuilder: Transaction) => Promise<string>;

// Fake broadcast function.
// Note that the default locktime is 0 in order to avoid cashscript making a network call to get
// latest blockheight. However, if some other value is desired it can be passed in. Pass in undefined
// if you want to have cashscript make the network call for latest blockheight.
export const createFakeBroadcastWithFakeLocktime = function(locktime: number | undefined = 0): BroadcastFunction
{
	const fakeBroadcast = async (transactionBuilder: Transaction): Promise<string> =>
	{
		// Set the locktime (or not, if undefined)
		if(typeof locktime !== 'undefined')
		{
			transactionBuilder.withTime(locktime);
		}

		// Build the transaction rather than broadcasting.
		return transactionBuilder.build();
	};

	return fakeBroadcast;
};

// Create a fake version of the bitcoincash-util::broadcastTransaction function that
// returns the transaction without broadcasting
export type BroadcastTransactionFunction = (transactionHex: string) => Promise<string>;
export const createFakeBroadcastTransaction = function(): BroadcastTransactionFunction
{
	const fakeBroadcast =
		async (transactionHex: string): Promise<string> => transactionHex;

	return fakeBroadcast;
};

// Create a libauth compatible source output to use in the Authentication Program for P2PKH
export const createSourceOutputP2PKH = function(
	publicKeyHex: string,
	satoshis: bigint,
): Output
{
	const publicKeyHashBin = hash160(hexToBin(publicKeyHex));
	const lockingBytecode = encodeLockingBytecodeP2pkh(publicKeyHashBin);
	const sourceOutput: Output = { lockingBytecode, valueSatoshis: satoshis };

	return sourceOutput;
};

// Create a libauth compatible source output to use in the Authentication Program for P2SH32
export const createSourceOutputP2SH32 = function(
	unlockingScriptHex: string,
	satoshis: bigint,
): Output
{
	const unlockingScriptHash = hash256(hexToBin(unlockingScriptHex));
	const lockingBytecode = encodeLockingBytecodeP2sh32(unlockingScriptHash);
	const sourceOutput: Output = { lockingBytecode, valueSatoshis: satoshis };

	return sourceOutput;
};

// Create a libauth compatible Authentication Program for P2PKH (for a single input with provided index) to be evaluated
export const createProgramP2PKH = function(
	transactionHex: string,
	publicKeyHex: string,
	satoshis: bigint,
	inputIndex: number = 0,
): AuthenticationProgramBCH
{
	const sourceOutputs = [];
	sourceOutputs[inputIndex] = createSourceOutputP2PKH(publicKeyHex, satoshis);
	const transaction = decodeTransactionUnsafe(hexToBin(transactionHex));
	const program: AuthenticationProgramBCH = { inputIndex, sourceOutputs, transaction };

	return program;
};

// Create a libauth compatible Authentication Program for P2SH32 (for a single input with provided index) to be evaluated
export const createProgramP2SH32 = function(
	transactionHex: string,
	unlockingScriptHex: string,
	satoshis: bigint,
	inputIndex: number = 0,
): AuthenticationProgramBCH
{
	const sourceOutputs = [];
	sourceOutputs[inputIndex] = createSourceOutputP2SH32(unlockingScriptHex, satoshis);
	const transaction = decodeTransactionUnsafe(hexToBin(transactionHex));
	const program: AuthenticationProgramBCH = { inputIndex, sourceOutputs, transaction };

	return program;
};

// Create a libauth compatible source output to use in the Authentication Program
export const createSourceOutput = async function(
	manager: AnyHedgeManager,
	contractData: ContractData,
	satoshis: bigint,
): Promise<Output>
{
	const contractInstance = await manager.compileContract(contractData.parameters);
	const lockingBytecode = hexToBin(addressToLockScript(contractInstance.address));
	const sourceOutput: Output = { lockingBytecode, valueSatoshis: satoshis };

	return sourceOutput;
};

// Create a libauth compatible Authentication Program (for a single input with provided index) to be evaluated
export const createProgram = async function(
	manager: AnyHedgeManager,
	contractData: ContractData,
	transactionHex: string,
	satoshis: bigint,
	inputIndex: number = 0,
): Promise<AuthenticationProgramBCH>
{
	const sourceOutputs = [];
	sourceOutputs[inputIndex] = await createSourceOutput(manager, contractData, satoshis);
	const transaction = decodeTransaction(hexToBin(transactionHex)) as LibauthTransaction;
	const program: AuthenticationProgramBCH = { inputIndex, sourceOutputs, transaction };

	return program;
};

// Evaluate a libauth Authentication Program on a libauth VM
export const evaluateProgram = function(program: AuthenticationProgramBCH):
{ result: string | true; summary: string; trace: AuthenticationProgramStateCommon[] }
{
	const vm = createVirtualMachineBCH();
	const trace = vm.debug(program) as AuthenticationProgramStateCommon[];
	const result = vm.stateSuccess(trace[trace.length - 1]);
	const summary = stringifyDebugTraceSummary(summarizeDebugTrace(trace));

	return { result, summary, trace };
};

// Test an `AuthenticationProgramBCH`, on failure, log a trace summary
export const programReturnsExpectedResult = (program: AuthenticationProgramBCH, expectedResult: string | true, programType?: string): void =>
{
	const { result, summary } = evaluateProgram(program);
	if(result !== expectedResult)
	{
		console.log(`Trace summary ${programType ? `for ${programType}` : ''}:`);
		console.log(summary);
	}
	expect(result).toEqual(expectedResult);
};

// Generates the meep command to debug a libauth Authentication Program
export const meepProgram = function(program: AuthenticationProgramBCH): string
{
	// Serialize the spending transaction from a Transaction object to a hex string
	const transactionHex = binToHex(encodeTransaction(program.transaction));

	// Extract the input index from the program
	const { inputIndex } = program;

	// Serialize the input's amount from a 64-bit little endian Uint8Array to a number
	const inputAmount = program.sourceOutputs[program.inputIndex].valueSatoshis;

	// Serialize the locking script from a Uint8Array to a hex string
	const inputLockingScript = binToHex(program.sourceOutputs[program.inputIndex].lockingBytecode);

	return `meep debug --tx=${transactionHex} --idx=${inputIndex} --amt=${inputAmount} --pkscript=${inputLockingScript}`;
};

// Create contract data filled with default fixture data
export const loadDefaultContractData = async function(
	manager: AnyHedgeManager,
	overrides: Partial<ContractCreationParameters> = {},
): Promise<ContractData>
{
	const VALID_ORACLE_MESSAGE = await OracleData.createPriceMessage(Number(START_TIMESTAMP), 1, 1, Number(DEFAULT_START_PRICE));
	const VALID_ORACLE_SIGNATURE = await OracleData.signMessage(VALID_ORACLE_MESSAGE, ORACLE_WIF);

	const defaultCreationParameters: ContractCreationParameters =
	{
		takerSide: TAKER_SIDE,
		makerSide: MAKER_SIDE,
		oraclePublicKey: ORACLE_PUBKEY,
		shortPayoutAddress: SHORT_ADDRESS,
		longPayoutAddress: LONG_ADDRESS,
		nominalUnits: DEFAULT_NOMINAL_UNITS,
		startingOracleMessage: binToHex(VALID_ORACLE_MESSAGE),
		startingOracleSignature: binToHex(VALID_ORACLE_SIGNATURE),
		maturityTimestamp: START_TIMESTAMP + DEFAULT_DURATION,
		isSimpleHedge: VM_1_AS_TRUE,
		highLiquidationPriceMultiplier: DEFAULT_HIGH_LIQUIDATION_PRICE_MULTIPLIER,
		lowLiquidationPriceMultiplier: 1 - DEFAULT_VOLATILITY_PROTECTION,
		enableMutualRedemption: VM_1_AS_TRUE,
		shortMutualRedeemPublicKey: SHORT_PUBKEY,
		longMutualRedeemPublicKey: LONG_PUBKEY,
	};

	const creationParameters: ContractCreationParameters = { ...defaultCreationParameters, ...overrides };

	// Create a contract using the default parameters.
	const contractData = await manager.createContract(creationParameters);

	return contractData;
};

// Register a contract with default fixture data (and a random start timestamp)
export const registerDefaultContractData = async function(
	manager: AnyHedgeManager,
): Promise<ContractData>
{
	// NOTE: The below is using a Production USD Oracle Message/Signature.
	//       https://oracles.cash/oracles/02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818/547018
	const ORACLE_PUBLIC_KEY = '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818';
	const VALID_ORACLE_MESSAGE = hexToBin('8b330966ca580800b4580800d4e50000');
	const VALID_ORACLE_SIGNATURE = hexToBin('00139cb9f3418d1d71a731758a4d8cc1231a6b6576715b020dab6ffdfb28b4ee317074ba727131633afeab3571c2f486fd318c8ed4978f8a216615e8958fd811');

	// Parse the price message so that we can get the message timestamp.
	const parsedPriceMessage = await OracleData.parsePriceMessage(VALID_ORACLE_MESSAGE);

	// Set the start and end timestamp.
	const startTimestamp = BigInt(parsedPriceMessage.messageTimestamp);
	const endTimestamp = startTimestamp + DEFAULT_DURATION;

	// We need every contract we create to be a unique address for our tests.
	// To do this, we are going to generate a random number for nominal units between 0 and 1,000,000.
	// This means that, technically, this may fail in some cases, but the odds of that happening should be very low.
	const randomNominalUnits = 500 + (Math.round(Math.random() * 1_000_000));

	const registrationParameters: ContractRegistrationParameters =
	{
		takerSide: TAKER_SIDE,
		makerSide: MAKER_SIDE,
		oraclePublicKey: ORACLE_PUBLIC_KEY,
		shortPayoutAddress: SHORT_ADDRESS,
		longPayoutAddress: LONG_ADDRESS,
		nominalUnits: randomNominalUnits,
		startingOracleMessage: binToHex(VALID_ORACLE_MESSAGE),
		startingOracleSignature: binToHex(VALID_ORACLE_SIGNATURE),
		maturityTimestamp: endTimestamp,
		isSimpleHedge: VM_1_AS_TRUE,
		highLiquidationPriceMultiplier: DEFAULT_HIGH_LIQUIDATION_PRICE_MULTIPLIER,
		lowLiquidationPriceMultiplier: 1 - DEFAULT_VOLATILITY_PROTECTION,
		enableMutualRedemption: VM_1_AS_TRUE,
		shortMutualRedeemPublicKey: SHORT_PUBKEY,
		longMutualRedeemPublicKey: LONG_PUBKEY,
	};

	// Register a contract using the default parameters.
	const contractData = await manager.registerContractForSettlement(registrationParameters);

	return contractData;
};
