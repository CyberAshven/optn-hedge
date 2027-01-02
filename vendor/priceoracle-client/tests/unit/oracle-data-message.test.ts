import { describe, expect, it } from 'vitest';

import { OracleDataMessage } from '../../src/oracle-data-message.js';
import {
  priceMessages,
  metadataMessages,
  createMessagePayload,
  errorMessages,
  POSITIVE_ONE_BIN,
  ZERO_BIN,
  NEGATIVE_ONE_BIN,
} from './messages.js';
import { hexToBin } from '@bitauth/libauth';

describe('OracleDataMessage', () => {
  describe('Success cases', () => {
    describe('constructor', () => {
      // Remove the hex representation of the message from the test cases since it doesnt have fromHexObject factory method
      const testCases = [...priceMessages, ...metadataMessages].map(
        (message) => {
          return {
            raw: message.raw,
            representations: {
              fromBytesObject: message.representations.fromBytesObject,
            },
          };
        },
      );

      // Keys that are present on both price and metadata messages
      const requiredKeys = [
        'publicKey',
        'signature',
        'message',
        'messageTimestamp',
        'messageSequence',
        'dataSequenceOrType',
        'dataContent',
      ];

      it.each(testCases)(`constructor()`, (testCase) => {
        const oracleDataMessage = new OracleDataMessage(
          testCase.representations.fromBytesObject,
        );

        requiredKeys.forEach((key) => {
          expect(oracleDataMessage[key]).toStrictEqual(
            testCase.raw.payload[key],
          );
        });
      });
    });

    describe('verifyMessageStructure', () => {
      const successCases = [
        { message: new Uint8Array(16), expectedLength: 16 },
        { message: new Uint8Array(16), expectedLength: 0 },
        { message: new Uint8Array(32), expectedLength: 32 },
        { message: new Uint8Array(32), expectedLength: 0 },
        { message: new Uint8Array(40), expectedLength: 40 },
        { message: new Uint8Array(40), expectedLength: 0 },
      ] as const;

      it.each(successCases)(`verifyMessageStructure()`, (testCase) => {
        expect(() =>
          OracleDataMessage.verifyMessageStructure(
            {
              message: testCase.message,
              signature: new Uint8Array(),
              publicKey: new Uint8Array(),
            },
            testCase.expectedLength,
          ),
        ).not.toThrow();
      });
    });

    describe('validateScriptIntegerBoundaries', () => {
      const testCases = [
        {
          name: 'positive integer',
          value: 1,
          byteLength: 1,
          allowNegative: false,
          allowPositive: true,
          allowZero: false,
        },
        {
          name: 'negative integer',
          value: -1,
          byteLength: 1,
          allowNegative: true,
          allowPositive: false,
          allowZero: false,
        },
        {
          name: 'zero',
          value: 0,
          byteLength: 1,
          allowNegative: false,
          allowPositive: false,
          allowZero: true,
        },
      ] as const;

      it.each(testCases)(`validateScriptIntegerBoundaries()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateScriptIntegerBoundaries(
            testCase.name,
            testCase.value,
            testCase.byteLength,
            testCase.allowNegative,
            testCase.allowPositive,
            testCase.allowZero,
          ),
        ).not.toThrow();
      });
    });

    describe('validateDataSequenceOrType', () => {
      const testCases = [POSITIVE_ONE_BIN, NEGATIVE_ONE_BIN] as const;

      it.each(testCases)(`validateDataSequenceOrType()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateDataSequenceOrType({
            message: createMessagePayload(testCase, 8),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).not.toThrow();
      });
    });

    describe('validateMessageTimestamp', () => {
      const testCases = [POSITIVE_ONE_BIN] as const;

      it.each(testCases)(`validateMessageTimestamp()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateMessageTimestamp({
            message: createMessagePayload(testCase, 0),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).not.toThrow();
      });
    });

    describe('validateMessageSequence', () => {
      const testCases = [POSITIVE_ONE_BIN] as const;

      it.each(testCases)(`validateMessageSequence()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateMessageSequence({
            message: createMessagePayload(testCase, 4),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).not.toThrow();
      });
    });
  });

  describe('Error cases', () => {
    describe('constructor', () => {
      const testCases = [...errorMessages];

      it.each(testCases)(`constructor()`, (testCase) => {
        // Convert hex to bytes
        const bytesObject = {
          publicKey: hexToBin(testCase.representations.fromHex.publicKey),
          message: hexToBin(testCase.representations.fromHex.message),
          signature: hexToBin(testCase.representations.fromHex.signature),
        };

        expect(() => new OracleDataMessage(bytesObject)).toThrow();
      });
    });

    describe('verifyMessageStructure', () => {
      const testCases = [
        {
          message: new Uint8Array(8),
          expectedLength: 0,
          error:
            'Failed to parse oracle message, provided message size (8 bytes) is less than the minimum 12.',
        },
        {
          message: new Uint8Array(16),
          expectedLength: 17,
          error:
            'Failed to parse oracle message, provided message size (16 bytes) does not match the expected size of 17 bytes.',
        },
      ] as const;

      it.each(testCases)(`verifyMessageStructure()`, (testCase) => {
        expect(() =>
          OracleDataMessage.verifyMessageStructure(
            {
              message: testCase.message,
              signature: new Uint8Array(),
              publicKey: new Uint8Array(),
            },
            testCase.expectedLength,
          ),
        ).toThrow(testCase.error);
      });
    });

    describe('validateScriptIntegerBoundaries', () => {
      const testCases = [
        {
          name: 'negative integer',
          value: -1,
          byteLength: 1,
          allowNegative: false,
          allowPositive: true,
          allowZero: true,
          error: 'Expected negative integer to be non-negative, but got -1.',
        },
        {
          name: 'positive integer',
          value: 1,
          byteLength: 1,
          allowNegative: true,
          allowPositive: false,
          allowZero: true,
          error: 'Expected positive integer to be non-positive, but got 1.',
        },
        {
          name: 'zero',
          value: 0,
          byteLength: 1,
          allowNegative: true,
          allowPositive: true,
          allowZero: false,
          error: 'Expected zero to be non-zero, but got 0.',
        },
        {
          name: 'string number',
          value: '1' as unknown as number,
          byteLength: 1,
          allowNegative: true,
          allowPositive: true,
          allowZero: true,
          error: 'Expected string number to be a number, but got string.',
        },
        {
          name: 'float number',
          value: 1.1,
          byteLength: 1,
          allowNegative: true,
          allowPositive: true,
          allowZero: true,
          error: 'Expected float number to be an integer, but got 1.1.',
        },
        {
          name: 'max integer',
          value: 2 ** 16,
          byteLength: 2,
          allowNegative: true,
          allowPositive: true,
          allowZero: true,
          error:
            'Expected max integer to be a number less than 32767, but got 65536.',
        },
      ] as const;

      it.each(testCases)(`validateScriptIntegerBoundaries()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateScriptIntegerBoundaries(
            testCase.name,
            testCase.value,
            testCase.byteLength,
            testCase.allowNegative,
            testCase.allowPositive,
            testCase.allowZero,
          ),
        ).toThrow(testCase.error);
      });
    });

    describe('validateDataSequenceOrType', () => {
      const testCases = [
        {
          message: ZERO_BIN,
          error: 'Expected dataSequenceOrType to be non-zero, but got 0.',
        },
      ] as const;

      it.each(testCases)(`validateDataSequenceOrType()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateDataSequenceOrType({
            message: createMessagePayload(testCase.message, 8),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).toThrow(testCase.error);
      });
    });

    describe('validateMessageTimestamp', () => {
      const testCases = [
        {
          message: ZERO_BIN,
          error: 'Expected messageTimestamp to be non-zero, but got 0.',
        },
        {
          message: NEGATIVE_ONE_BIN,
          error: 'Expected messageTimestamp to be non-negative, but got -1.',
        },
      ] as const;

      it.each(testCases)(`validateMessageTimestamp()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateMessageTimestamp({
            message: createMessagePayload(testCase.message, 0),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).toThrow(testCase.error);
      });
    });

    describe('validateMessageSequence', () => {
      const testCases = [
        {
          message: ZERO_BIN,
          error: 'Expected messageSequence to be non-zero, but got 0.',
        },
        {
          message: NEGATIVE_ONE_BIN,
          error: 'Expected messageSequence to be non-negative, but got -1.',
        },
      ] as const;

      it.each(testCases)(`validateMessageSequence()`, (testCase) => {
        expect(() =>
          OracleDataMessage.validateMessageSequence({
            message: createMessagePayload(testCase.message, 4),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).toThrow(testCase.error);
      });
    });
  });
});
