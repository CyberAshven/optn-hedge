import { describe, expect, it } from 'vitest';

import { OraclePriceMessage } from '../../src/oracle-price-message.js';
import {
  createMessagePayload,
  metadataMessages,
  priceMessages,
  errorMessages,
  POSITIVE_ONE_BIN,
  ZERO_BIN,
  NEGATIVE_ONE_BIN,
} from './messages.js';

describe('OraclePriceMessage', () => {
  describe('Success cases', () => {
    describe('constructor', () => {
      const testCases = [...priceMessages];

      const fromMethods = [
        { name: 'from' },
        { name: 'fromHexObject' },
        { name: 'fromBytesObject' },
      ];

      fromMethods.forEach(({ name }) => {
        it.each(testCases)(`${name}()`, ({ raw, representations }) => {
          const value = representations[name];
          const oraclePriceMessage = OraclePriceMessage[name](value);

          // Compare to expected payload. Because we use getters, we need to compare directly
          Object.entries(raw.payload).forEach(([key, value]) => {
            expect(oraclePriceMessage[key]).toStrictEqual(value);
          });
        });
      });
    });

    describe('create', () => {
      const privateKey = 'Kwrwybpzzi6TJz8jagPdD54M8FE2QhdVBqJnKhju9hatnCZ5fSph';

      const testCases = [...priceMessages] as const;

      it.each(testCases)(`create()`, ({ raw }) => {
        const oraclePriceMessage = OraclePriceMessage.create(
          privateKey,
          raw.payload,
        );

        // Compare to expected payload. Because we use getters, we need to compare directly
        Object.entries(raw.payload).forEach(([key, value]) => {
          expect(oraclePriceMessage[key]).toStrictEqual(value);
        });
      });
    });

    describe('validateMessagePrice', () => {
      const testCases = [POSITIVE_ONE_BIN] as const;

      it.each(testCases)(`validateMessagePrice()`, (testCase) => {
        expect(() =>
          OraclePriceMessage.validateMessagePrice({
            message: createMessagePayload(testCase, 12),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).not.toThrow();
      });
    });

    describe('validateDataSequence', () => {
      const testCases = [POSITIVE_ONE_BIN] as const;

      it.each(testCases)(`validateDataSequence()`, (testCase) => {
        expect(() =>
          OraclePriceMessage.validateDataSequence({
            message: createMessagePayload(testCase, 8),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).not.toThrow();
      });
    });

    describe('isPriceMessage', () => {
      const testCases = [...metadataMessages, ...priceMessages];

      it.each(testCases)(`isPriceMessage()`, (testCase) => {
        expect(
          OraclePriceMessage.isPriceMessage(
            testCase.representations.fromBytesObject.message,
          ),
        ).toBe(testCase.raw.type === OraclePriceMessage);
      });
    });
  });

  describe('Error cases', () => {
    describe('constructor', () => {
      const testCases = [...metadataMessages];

      it.each(testCases)(`constructor()`, (testCase) => {
        expect(
          () =>
            new OraclePriceMessage(testCase.representations.fromBytesObject),
        ).toThrow();
      });
    });

    describe('from', () => {
      const testCases = [...errorMessages] as const;

      it.each(testCases)(`from()`, (testCase) => {
        expect(() =>
          OraclePriceMessage.from(testCase.representations.fromHex),
        ).toThrow(testCase.error);
      });
    });

    describe('validateMessagePrice', () => {
      const testCases = [
        {
          message: NEGATIVE_ONE_BIN,
          error: 'Expected priceValue to be non-negative, but got -1.',
        },
        {
          message: ZERO_BIN,
          error: 'Expected priceValue to be non-zero, but got 0.',
        },
      ] as const;

      it.each(testCases)(`validateMessagePrice()`, (testCase) => {
        expect(() =>
          OraclePriceMessage.validateMessagePrice({
            message: createMessagePayload(testCase.message, 12),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).toThrow(testCase.error);
      });
    });

    describe('validateDataSequence', () => {
      const testCases = [
        {
          message: ZERO_BIN,
          error: 'Expected dataSequence to be non-zero, but got 0.',
        },
        {
          message: NEGATIVE_ONE_BIN,
          error: 'Expected dataSequence to be non-negative, but got -1.',
        },
      ] as const;

      it.each(testCases)(`validateDataSequence()`, (testCase) => {
        expect(() =>
          OraclePriceMessage.validateDataSequence({
            message: createMessagePayload(testCase.message, 8),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).toThrow(testCase.error);
      });
    });
  });
});
