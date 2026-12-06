import { describe, expect, it } from 'vitest';

import { OraclePackedMessage } from '../../src/oracle-packed-message.js';
import { priceMessages, metadataMessages } from './messages.js';
import { hexToBin } from '@bitauth/libauth';

describe('OraclePackedMessage', () => {
  describe('Success cases', () => {
    describe('constructor', () => {
      const testCases = [...priceMessages, ...metadataMessages];

      const requiredKeys = ['publicKey', 'signature', 'message'];

      it.each(testCases)(`constructor()`, (testCase) => {
        const oraclePackedMessage = new OraclePackedMessage(
          testCase.representations.fromBytesObject,
        );

        requiredKeys.forEach((key) => {
          expect(oraclePackedMessage[key]).toStrictEqual(
            testCase.raw.payload[key],
          );
        });
      });
    });

    describe('toHexObject', () => {
      const testCases = [...priceMessages, ...metadataMessages];

      it.each(testCases)(
        'should be able to convert the OraclePackedMessage to a hex object',
        (testCase) => {
          const oraclePackedMessage = new OraclePackedMessage(
            testCase.representations.fromBytesObject,
          );
          const hexObject = oraclePackedMessage.toHexObject();
          expect(hexObject.message).toStrictEqual(
            testCase.representations.fromHexObject.message,
          );
        },
      );
    });

    describe('verifyMessageSignature', () => {
      const testCases = [...priceMessages, ...metadataMessages];

      it.each(testCases)(
        'should be able to verify the signature of the message',
        (testCase) => {
          OraclePackedMessage.verifyMessageSignature(
            testCase.representations.fromBytesObject,
          );
        },
      );
    });

    describe('signMessage', () => {
      const testCases = [...priceMessages, ...metadataMessages];

      const privateKeys = [
        'Kwrwybpzzi6TJz8jagPdD54M8FE2QhdVBqJnKhju9hatnCZ5fSph',
        hexToBin(
          '1328127dbab364e47722b639dfd37c3d951273805a21066df77827d2249028b9',
        ),
      ] as const;

      it.each(privateKeys)(
        'should be able to sign the message with a private key',
        (privateKey) => {
          testCases.forEach((testCase) => {
            const oraclePackedMessage = OraclePackedMessage.signMessage(
              privateKey,
              testCase.representations.fromBytesObject.message,
            );
            expect(oraclePackedMessage.signature).toStrictEqual(
              testCase.raw.payload.signature,
            );
          });
        },
      );
    });

    describe('isHexMessage', () => {
      const testCases = [...priceMessages, ...metadataMessages];

      it.each(testCases)(
        'should return true if the message is a hex message',
        (testCase) => {
          expect(
            OraclePackedMessage.isHexMessage(
              testCase.representations.fromHexObject,
            ),
          ).toBe(true);
        },
      );

      it.each(testCases)(
        'should return false if the message is not a hex message',
        (testCase) => {
          expect(
            OraclePackedMessage.isHexMessage(
              testCase.representations.fromBytesObject,
            ),
          ).toBe(false);
        },
      );
    });

    describe('isBytesMessage', () => {
      const testCases = [...priceMessages, ...metadataMessages];

      it.each(testCases)(
        'should return true if the message is a bytes message',
        (testCase) => {
          expect(
            OraclePackedMessage.isBytesMessage(
              testCase.representations.fromBytesObject,
            ),
          ).toBe(true);
        },
      );

      it.each(testCases)(
        'should return false if the message is not a bytes message',
        (testCase) => {
          expect(
            OraclePackedMessage.isBytesMessage(
              testCase.representations.fromHexObject,
            ),
          ).toBe(false);
        },
      );
    });
  });

  describe('Error cases', () => {
    describe('constructor', () => {
      const testCases = [
        [
          {
            publicKey: hexToBin('00'),
            message: hexToBin('00'),
            signature: hexToBin('00'),
          },
          'Public key must be 33 or 65 bytes long',
        ],
      ] as const;

      testCases.forEach(([message, expectedError]) => {
        it(`should throw an error if the message is invalid: ${expectedError}`, () => {
          expect(() => new OraclePackedMessage(message)).toThrow(expectedError);
        });
      });
    });

    describe('verifyMessageSignature', () => {
      const testCases = [
        {
          publicKey: hexToBin(
            '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
          ),
          message: hexToBin('3b512868010000001400000064000000'),
          signature: hexToBin('invalid_signature'),
        },
        {
          publicKey: hexToBin(
            '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
          ),
          message: hexToBin('3b512868010000001400000064000000'),
          signature: hexToBin(
            'abe767201aa6dd479132c78bb843a3cd03edfefcbb0376f4fed17813366ace64d53ed26d21650df0baa5e311249f63d4dd0b8b4aac9b84cb61e04303389a5281',
          ),
        },
      ] as const;

      it.each(testCases)(
        'should throw an error if the signature is invalid',
        (testCase) => {
          expect(() =>
            OraclePackedMessage.verifyMessageSignature(testCase),
          ).toThrow('Invalid message signature');
        },
      );
    });

    describe('signMessage', () => {
      const testCases = [
        [
          '1328127dbab364e47722b639dfd37c3d951273805a21066df77827d2249028b9',
          'Invalid private key WIF',
        ],
        [
          new Uint8Array(32),
          'Failed to sign message: Failed to sign message hash. The private key is not valid',
        ],
        [
          // Public key being passed instead of a private key
          hexToBin(
            '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
          ),
          // offset is out of bounds is a Libauth error, which is thrown when the length of the key is incorrect
          'offset is out of bounds',
        ],
      ] as const;

      it.each(testCases)(
        'should throw an error if the private key is invalid',
        (privateKey, expectedError) => {
          expect(() =>
            OraclePackedMessage.signMessage(privateKey, new Uint8Array(32)),
          ).toThrow(expectedError);
        },
      );
    });
  });
});
