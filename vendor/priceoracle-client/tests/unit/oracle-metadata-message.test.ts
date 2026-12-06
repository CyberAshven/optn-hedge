import { describe, expect, it } from 'vitest';

import { OracleMetadataMessage } from '../../src/oracle-metadata-message.js';
import {
  createMessagePayload,
  errorMessages,
  metadataMessages,
  priceMessages,
  POSITIVE_ONE_BIN,
  ZERO_BIN,
  NEGATIVE_ONE_BIN,
} from './messages.js';

describe('OracleMetadataMessage', () => {
  describe('Success cases', () => {
    describe('constructor', () => {
      const testCases = [...metadataMessages];

      const fromMethods = [
        { name: 'from' },
        { name: 'fromHexObject' },
        { name: 'fromBytesObject' },
      ];

      fromMethods.forEach(({ name }) => {
        it.each(testCases)(`${name}()`, ({ raw, representations }) => {
          const value = representations[name];
          const oracleMetadataMessage = OracleMetadataMessage[name](value);

          // Compare to expected payload. Because we use getters, we need to compare directly
          Object.entries(raw.payload).forEach(([key, value]) => {
            expect(oracleMetadataMessage[key]).toStrictEqual(value);
          });
        });
      });
    });

    describe('create', () => {
      const privateKey = 'Kwrwybpzzi6TJz8jagPdD54M8FE2QhdVBqJnKhju9hatnCZ5fSph';

      const testCases = [...metadataMessages] as const;

      it.each(testCases)(`create()`, ({ raw }) => {
        const oracleMetadataMessage = OracleMetadataMessage.create(
          privateKey,
          raw.payload,
        );

        // Compare to expected payload. Because we use getters, we need to compare directly
        Object.entries(raw.payload).forEach(([key, value]) => {
          expect(oracleMetadataMessage[key]).toStrictEqual(value);
        });
      });
    });

    describe('isMetadataMessage', () => {
      const testCases = [...metadataMessages, ...priceMessages];

      it.each(testCases)(`isMetadataMessage()`, ({ raw, representations }) => {
        expect(
          OracleMetadataMessage.isMetadataMessage(
            representations.fromBytesObject.message,
          ),
        ).toBe(raw.type === OracleMetadataMessage);
      });
    });

    describe('validateMetadataType', () => {
      const testCases = [NEGATIVE_ONE_BIN] as const;

      it.each(testCases)(`validateMetadataType()`, (value) => {
        expect(() =>
          OracleMetadataMessage.validateMetadataType({
            message: createMessagePayload(value, 8),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).not.toThrow();
      });
    });
  });

  describe('Error cases', () => {
    describe('constructor', () => {
      const testCases = [...priceMessages];

      it.each(testCases)(`constructor()`, (testCase) => {
        expect(
          () =>
            new OracleMetadataMessage(testCase.representations.fromBytesObject),
        ).toThrow();
      });
    });

    describe('from', () => {
      const testCases = [...errorMessages];

      it.each(testCases)(`from()`, (testCase) => {
        expect(() =>
          OracleMetadataMessage.from(testCase.representations.fromHex),
        ).toThrow(testCase.error);
      });
    });

    describe('validateMetadataType', () => {
      const testCases = [
        {
          message: POSITIVE_ONE_BIN,
          error: 'Expected metadataType to be non-positive, but got 1.',
        },
        {
          message: ZERO_BIN,
          error: 'Expected metadataType to be non-zero, but got 0.',
        },
      ] as const;

      it.each(testCases)(`validateMetadataType()`, (testCase) => {
        expect(() =>
          OracleMetadataMessage.validateMetadataType({
            message: createMessagePayload(testCase.message, 8),
            signature: new Uint8Array(),
            publicKey: new Uint8Array(),
          }),
        ).toThrow(testCase.error);
      });
    });
  });
});
