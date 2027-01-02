import type { ContractParameters } from '../interfaces';
export declare const validateIsBigInt: (value: any, name: string) => void;
/**
 * Validates minimum integer division precision, which is used in various contract calculations.
 * Precision is defined in the context of integer division when the remainder portion (mod) is discarded.
 * Precision is fine when the relative distance between numbers is large, e.g. (1_000_000 / 7 = 142857 vs. 142857.142).
 * However, calculations become imprecise when the relative distance is small, e.g. (10 / 7 = 1 vs. 1.429, almost 50% error).
 *
 * @param positiveIntegerNumerator         {bigint} positive integer numerator value.
 * @param positiveIntegerDenominator       {bigint} positive integer denominator value.
 * @param minIntegerDivisionPrecisionSteps {bigint} positive integer required steps.
 *
 * @throws {Error} if validation fails.
 * @returns {Promise<void>}
 */
export declare const validateIntegerDivisionPrecision: (positiveIntegerNumerator: bigint, positiveIntegerDenominator: bigint, minIntegerDivisionPrecisionSteps: bigint) => Promise<void>;
/**
 * Validates a set of contract parameters against constraints that ensure safe execution and payout.
 *
 * There is a separate formal analysis of AnyHedge that identifies a set of input guarantees
 * for which the output is guaranteed to meet certain safety and policy requirements.
 * The formal analysis can be run from here:
 * https://github.com/CyberAshven/optn-hedge/blob/main/vendor/anyhedge-library/lib/util/constraints-validation-util.ts
 * Here we validate the parameters against the result of the analysis.
 * Some validations may be redundant, which is not considered a problem.
 *
 * @param startPrice {bigint} start price used to create the contract parameters.
 * @param contractParameters {ContractParameters} low level parameters that define a particular AnyHedge contract.
 *
 * @throws {Error} if validation fails.
 * @returns {void}
 */
export declare const validateContractExecutionSafetyConstraints: (startPrice: bigint, contractParameters: ContractParameters) => Promise<void>;
//# sourceMappingURL=constraints-validation-util.d.ts.map