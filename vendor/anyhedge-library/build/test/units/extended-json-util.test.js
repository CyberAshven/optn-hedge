import { encodeExtendedJson, encodeExtendedJsonObject, decodeExtendedJson, decodeExtendedJsonObject } from '../../lib/util/extended-json-util.js';
// Object Test-Case.
// NOTE: The nested objects are to test recursiveness.
const RAW_OBJECT = {
    number: 123,
    string: 'abc',
    bigint: 123n,
    boolean: true,
    null: null,
    array: [123, 'abc', 123n, true, null],
    nested: {
        number: 123,
        string: 'abc',
        bigint: 123n,
        boolean: true,
        null: null,
        array: [123, 'abc', 123n, true, null],
        nested: {
            number: 123,
            string: 'abc',
            bigint: 123n,
            boolean: true,
            null: null,
            array: [123, 'abc', 123n, true, null],
        },
    },
};
const EXTENDED_JSON_OBJECT = {
    number: 123,
    string: 'abc',
    bigint: '<bigint: 123n>',
    boolean: true,
    null: null,
    array: [123, 'abc', '<bigint: 123n>', true, null],
    nested: {
        number: 123,
        string: 'abc',
        bigint: '<bigint: 123n>',
        boolean: true,
        null: null,
        array: [123, 'abc', '<bigint: 123n>', true, null],
        nested: {
            number: 123,
            string: 'abc',
            bigint: '<bigint: 123n>',
            boolean: true,
            null: null,
            array: [123, 'abc', '<bigint: 123n>', true, null],
        },
    },
};
const EXTENDED_JSON_OBJECT_STRINGIFIED = JSON.stringify(EXTENDED_JSON_OBJECT);
// Array Test-Case.
const RAW_ARRAY = [
    123,
    'abc',
    123n,
    true,
    null,
    [123, 'abc', 123n, true, null],
];
const EXTENDED_JSON_ARRAY = [
    123,
    'abc',
    '<bigint: 123n>',
    true,
    null,
    [123, 'abc', '<bigint: 123n>', true, null],
];
const EXTENDED_JSON_ARRAY_STRINGIFIED = JSON.stringify(EXTENDED_JSON_ARRAY);
// Singular-value Test-Case (positive bigint).
const RAW_POSITIVE_BIGINT = 123n;
const EXTENDED_JSON_POSITIVE_BIGINT = '<bigint: 123n>';
const EXTENDED_JSON_POSITIVE_BIGINT_STRINGIFIED = JSON.stringify(EXTENDED_JSON_POSITIVE_BIGINT);
// Singular-value Test-Case (negative bigint).
const RAW_NEGATIVE_BIGINT = -123n;
const EXTENDED_JSON_NEGATIVE_BIGINT = '<bigint: -123n>';
const EXTENDED_JSON_NEGATIVE_BIGINT_STRINGIFIED = JSON.stringify(EXTENDED_JSON_NEGATIVE_BIGINT);
describe('encodeExtendedJson', () => {
    test('correctly encodes object', async () => {
        // Encode our raw object to an extended JSON string.
        const encodedString = encodeExtendedJson(RAW_OBJECT);
        expect(encodedString).toEqual(EXTENDED_JSON_OBJECT_STRINGIFIED);
    });
    test('correctly encodes array', async () => {
        // Encode our raw array to an extended JSON string.
        const encodedString = encodeExtendedJson(RAW_ARRAY);
        expect(encodedString).toEqual(EXTENDED_JSON_ARRAY_STRINGIFIED);
    });
    test('correctly encodes singular positive bigint', async () => {
        // Encode our bigint to an extended JSON string.
        const encodedString = encodeExtendedJson(RAW_POSITIVE_BIGINT);
        expect(encodedString).toEqual(EXTENDED_JSON_POSITIVE_BIGINT_STRINGIFIED);
    });
    test('correctly encodes singular negative bigint', async () => {
        // Encode our bigint to an extended JSON string.
        const encodedString = encodeExtendedJson(RAW_NEGATIVE_BIGINT);
        expect(encodedString).toEqual(EXTENDED_JSON_NEGATIVE_BIGINT_STRINGIFIED);
    });
});
describe('decodeExtendedJson', () => {
    test('correctly decodes object', async () => {
        // Decode our extended JSON string to an object.
        const decodedObject = decodeExtendedJson(EXTENDED_JSON_OBJECT_STRINGIFIED);
        expect(decodedObject).toEqual(RAW_OBJECT);
    });
    test('correctly decodes array', async () => {
        // Decode our extended JSON string to an object.
        const decodedArray = decodeExtendedJson(EXTENDED_JSON_ARRAY_STRINGIFIED);
        expect(decodedArray).toEqual(RAW_ARRAY);
    });
    test('correctly decodes singular positive bigint', async () => {
        // Decode our extended JSON string to an object.
        const decodedBigint = decodeExtendedJson(EXTENDED_JSON_POSITIVE_BIGINT_STRINGIFIED);
        expect(decodedBigint).toEqual(RAW_POSITIVE_BIGINT);
    });
    test('correctly decodes singular negative bigint', async () => {
        // Decode our extended JSON string to an object.
        const decodedBigint = decodeExtendedJson(EXTENDED_JSON_NEGATIVE_BIGINT_STRINGIFIED);
        expect(decodedBigint).toEqual(RAW_NEGATIVE_BIGINT);
    });
});
describe('encodeExtendedJsonObject', () => {
    test('correctly encodes object', async () => {
        // Encode our raw object.
        const encodedObject = encodeExtendedJsonObject(RAW_OBJECT);
        expect(encodedObject).toEqual(EXTENDED_JSON_OBJECT);
    });
    test('correctly encodes array', async () => {
        // Encode our raw array.
        const encodedArray = encodeExtendedJsonObject(RAW_ARRAY);
        expect(encodedArray).toEqual(EXTENDED_JSON_ARRAY);
    });
    test('correctly encodes singular positive bigint', async () => {
        // Encode our raw bigint.
        const encodedBigInt = encodeExtendedJsonObject(RAW_POSITIVE_BIGINT);
        expect(encodedBigInt).toEqual(EXTENDED_JSON_POSITIVE_BIGINT);
    });
    test('correctly encodes singular negative bigint', async () => {
        // Encode our raw bigint.
        const encodedBigInt = encodeExtendedJsonObject(RAW_NEGATIVE_BIGINT);
        expect(encodedBigInt).toEqual(EXTENDED_JSON_NEGATIVE_BIGINT);
    });
});
describe('decodeExtendedJsonObject', () => {
    test('correctly decodes object', async () => {
        // Decode our Extended JSON encoded object.
        const decodedObject = decodeExtendedJsonObject(EXTENDED_JSON_OBJECT);
        expect(decodedObject).toEqual(RAW_OBJECT);
    });
    test('correctly decodes array', async () => {
        // Decode our Extended JSON encoded array.
        const decodedArray = decodeExtendedJsonObject(EXTENDED_JSON_ARRAY);
        expect(decodedArray).toEqual(RAW_ARRAY);
    });
    test('correctly decodes singular positive bigint', async () => {
        // Decode our Extended JSON encoded array.
        const decodedBigInt = decodeExtendedJsonObject(EXTENDED_JSON_POSITIVE_BIGINT);
        expect(decodedBigInt).toEqual(RAW_POSITIVE_BIGINT);
    });
    test('correctly decodes singular negative bigint', async () => {
        // Decode our Extended JSON encoded array.
        const decodedBigInt = decodeExtendedJsonObject(EXTENDED_JSON_NEGATIVE_BIGINT);
        expect(decodedBigInt).toEqual(RAW_NEGATIVE_BIGINT);
    });
});
//# sourceMappingURL=extended-json-util.test.js.map