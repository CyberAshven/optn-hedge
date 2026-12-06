import debugLogger from 'debug';
export declare const debug: {
    action: debugLogger.Debugger;
    object: debugLogger.Debugger;
    errors: debugLogger.Debugger;
    params: debugLogger.Debugger;
    result: debugLogger.Debugger;
};
/**
 * Apply binToHex to all properties of an object.
 *
 * @param object   object with only Uint8Arrays as property values.
 *
 * @returns an object with all property values being hex strings
 * @private
 */
export declare const propertiesBinToHex: (object: {
    [key: string]: Uint8Array;
}) => {
    [key: string]: string;
};
/**
 * Apply hexToBin to all properties of an object
 *
 * @param object   object with only hex strings as property values
 *
 * @returns an object with all property values being Uint8Arrays
 * @private
 */
export declare const propertiesHexToBin: (object: {
    [key: string]: string;
}) => {
    [key: string]: Uint8Array;
};
/**
 * Abs for bigint
 *
 * @param {bigint} value
 *
 * @returns {bigint}
 * @throws {Error} for empty value sequence
 * @private
 */
export declare const bigIntAbs: (value: bigint) => bigint;
/**
 * Min for bigint
 * Adapted from implementation here: https://stackoverflow.com/a/61324746/377366
 *
 * @param {...bigint[]} values
 *
 * @returns {bigint}
 * @throws {Error} for empty value sequence
 * @private
 */
export declare const bigIntMin: (...values: bigint[]) => bigint;
/**
 * Max for bigint
 * Adapted from implementation here: https://stackoverflow.com/a/61324746/377366
 *
 * @param {...bigint[]} values
 *
 * @returns {bigint}
 * @throws {Error} for empty value sequence
 * @private
 */
export declare const bigIntMax: (...values: bigint[]) => bigint;
//# sourceMappingURL=javascript-util.d.ts.map