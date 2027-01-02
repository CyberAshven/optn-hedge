import { describe, expect, it } from 'vitest';

import {
  OracleMessage,
  OracleMetadataMessage,
  OraclePriceMessage,
} from '../../src/index.js';
import { priceMessages, metadataMessages, errorMessages } from './messages.js';

describe('OracleMessage', () => {
  describe('Success cases', () => {
    const testCases = [...priceMessages, ...metadataMessages];

    it.each(testCases)(`from()`, (testCase) => {
      Object.values(testCase.representations).forEach((value) => {
        const oracleMessage = OracleMessage.from(value);

        // Make sure its the correct instance type
        expect(oracleMessage).toBeInstanceOf(testCase.raw.type);

        // Compare to expected payload. Because we use getters, we need to compare directly
        Object.entries(testCase.raw.payload).forEach(([key, value]) => {
          expect(oracleMessage[key]).toStrictEqual(value);
        });
      });
    });

    describe('isMetadataMessage', () => {
      const testCases = [...metadataMessages, ...priceMessages];

      it.each(testCases)(`isMetadataMessage()`, ({ raw, representations }) => {
        Object.values(representations).forEach((value) => {
          const oracleMessage = OracleMessage.from(value);

          expect(OracleMessage.isMetadataMessage(oracleMessage)).toBe(
            raw.type === OracleMetadataMessage,
          );
        });
      });
    });

    describe('isPriceMessage', () => {
      const testCases = [...metadataMessages, ...priceMessages];

      it.each(testCases)(`isPriceMessage()`, ({ raw, representations }) => {
        Object.values(representations).forEach((value) => {
          const oracleMessage = OracleMessage.from(value);

          expect(OracleMessage.isPriceMessage(oracleMessage)).toBe(
            raw.type === OraclePriceMessage,
          );
        });
      });
    });
  });

  describe('Error cases', () => {
    const testCases = [
      ...errorMessages,
      {
        error: 'Invalid message type',
        representations: {
          fromHex: {
            publicKey:
              '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
            message: '510b1e68010000000000000064000000',
            signature:
              'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
          },
        },
      },
      {
        error: 'Invalid message type',
        representations: {
          fromHex: {
            publicKey:
              '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
            message: '510b1e68010000000000000064000000',
            signature:
              'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
          },
        },
      },
      {
        error: 'Offset is outside the bounds of the DataView',
        representations: {
          fromHex: {
            publicKey:
              '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
            message: '510b1e6801',
            signature:
              'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
          },
        },
      },
    ];

    it.each(testCases)(`from()`, (testCase) => {
      Object.values(testCase.representations).forEach((value) => {
        expect(() => OracleMessage.from(value)).toThrow(testCase.error);
      });
    });
  });
});
