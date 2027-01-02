import { hexToBin, utf8ToBin } from '@bitauth/libauth';
import { OraclePriceMessage } from '../../src/oracle-price-message';
import { OracleMetadataMessage } from '../../src/oracle-metadata-message';

export const createMessagePayload = (
  data: Uint8Array,
  offset: number,
  length = 16,
) => {
  const messageMask = new Uint8Array(length);
  messageMask.set(data, offset);
  return messageMask;
};

export const POSITIVE_ONE_BIN = new Uint8Array([0x01, 0x00, 0x00, 0x00]);
export const ZERO_BIN = new Uint8Array([0x00, 0x00, 0x00, 0x00]);
export const NEGATIVE_ONE_BIN = new Uint8Array([0xff, 0xff, 0xff, 0xff]);

/**
 * Messages were generated with @generalprotocols/price-oracle using:
 * wif: Kwrwybpzzi6TJz8jagPdD54M8FE2QhdVBqJnKhju9hatnCZ5fSph
 * privateKey: 1328127dbab364e47722b639dfd37c3d951273805a21066df77827d2249028b9
 */
export const priceMessages = [
  {
    raw: {
      type: OraclePriceMessage,
      payload: {
        publicKey: hexToBin(
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        ),
        message: hexToBin('3b512868010000001400000064000000'),
        signature: hexToBin(
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
        ),
        messageTimestamp: 1747472699,
        messageSequence: 1,
        dataSequenceOrType: 20,
        dataContent: hexToBin('64000000'),
        priceSequence: 20,
        priceValue: 100,
      },
    },
    representations: {
      from: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message: '3b512868010000001400000064000000',
        signature:
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
      },
      fromHexObject: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message: '3b512868010000001400000064000000',
        signature:
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
      },
      fromBytesObject: {
        publicKey: hexToBin(
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        ),
        message: hexToBin('3b512868010000001400000064000000'),
        signature: hexToBin(
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
        ),
      },
    },
  },
] as const;

export const metadataMessages = [
  {
    raw: {
      type: OracleMetadataMessage,
      payload: {
        publicKey: hexToBin(
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        ),
        message: hexToBin(
          '3b51286801000000caffffff74657374206d6574616461746120636f6e74656e74',
        ),
        signature: hexToBin(
          '7eb5dc537c291da3f6b56e8bd8a90ecccc2d14da374a2e296333dc127ee002dd2225a1da6bb238f040ea803bfcde561b73f79835a0f601690d57b4530396ce13',
        ),
        messageTimestamp: 1747472699,
        messageSequence: 1,
        dataSequenceOrType: -54,
        dataContent: utf8ToBin('test metadata content'),
        metadataType: -54,
        metadataContent: 'test metadata content',
        metadataTypeInfo: {
          name: 'SOURCE_NUMERATOR_UNIT_CODE',
          description:
            'Short code of the original source data numerator (Commonly ISO-4217 currency codes, but not required)',
          format: 'string',
        },
      },
    },
    representations: {
      from: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message:
          '3b51286801000000caffffff74657374206d6574616461746120636f6e74656e74',
        signature:
          '7eb5dc537c291da3f6b56e8bd8a90ecccc2d14da374a2e296333dc127ee002dd2225a1da6bb238f040ea803bfcde561b73f79835a0f601690d57b4530396ce13',
      },
      fromHexObject: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message:
          '3b51286801000000caffffff74657374206d6574616461746120636f6e74656e74',
        signature:
          '7eb5dc537c291da3f6b56e8bd8a90ecccc2d14da374a2e296333dc127ee002dd2225a1da6bb238f040ea803bfcde561b73f79835a0f601690d57b4530396ce13',
      },
      fromBytesObject: {
        publicKey: hexToBin(
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        ),
        message: hexToBin(
          '3b51286801000000caffffff74657374206d6574616461746120636f6e74656e74',
        ),
        signature: hexToBin(
          '7eb5dc537c291da3f6b56e8bd8a90ecccc2d14da374a2e296333dc127ee002dd2225a1da6bb238f040ea803bfcde561b73f79835a0f601690d57b4530396ce13',
        ),
      },
    },
  },
  {
    raw: {
      type: OracleMetadataMessage,
      payload: {
        publicKey: hexToBin(
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        ),
        message: hexToBin(
          '0b8828680100000085ffffff74657374206d6574616461746120636f6e74656e74',
        ),
        signature: hexToBin(
          '327a0c9bd2aad3675988637114b7c0e366a7fbee15c9f0a18f10cd41bb3c64972a1ecd320d896d5f59c7217568c3a67af657e39a912b5e6411c1e744a5885146',
        ),
        messageTimestamp: 1747486731,
        messageSequence: 1,
        dataSequenceOrType: -123,
        dataContent: utf8ToBin('test metadata content'),
        metadataType: -123,
        metadataContent: 'test metadata content',
        metadataTypeInfo: null,
      },
    },
    representations: {
      from: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message:
          '0b8828680100000085ffffff74657374206d6574616461746120636f6e74656e74',
        signature:
          '327a0c9bd2aad3675988637114b7c0e366a7fbee15c9f0a18f10cd41bb3c64972a1ecd320d896d5f59c7217568c3a67af657e39a912b5e6411c1e744a5885146',
      },
      fromHexObject: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message:
          '0b8828680100000085ffffff74657374206d6574616461746120636f6e74656e74',
        signature:
          '327a0c9bd2aad3675988637114b7c0e366a7fbee15c9f0a18f10cd41bb3c64972a1ecd320d896d5f59c7217568c3a67af657e39a912b5e6411c1e744a5885146',
      },
      fromBytesObject: {
        publicKey: hexToBin(
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        ),
        message: hexToBin(
          '0b8828680100000085ffffff74657374206d6574616461746120636f6e74656e74',
        ),
        signature: hexToBin(
          '327a0c9bd2aad3675988637114b7c0e366a7fbee15c9f0a18f10cd41bb3c64972a1ecd320d896d5f59c7217568c3a67af657e39a912b5e6411c1e744a5885146',
        ),
      },
    },
  },
] as const;

export const errorMessages = [
  {
    error: 'Invalid message encoding',
    representations: {
      fromHex: {
        publicKey: 'invalid_hex_string_public_key',
        message: 'invalid_hex_string_message',
        signature: 'invalid_hex_string_signature',
      },
    },
  },
  {
    error: 'Invalid message encoding',
    representations: {
      fromHex: {
        publicKey: 'invalid_public_key',
        message: '3b512868010000001400000064000000',
        signature:
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
      },
    },
  },
  {
    error: 'Invalid message encoding',
    representations: {
      fromHex: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de8108303',
        message: '3b512868010000001400000064000000',
        signature:
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
      },
    },
  },
  {
    error: 'Expected messageSequence to be non-negative, but got -1.',
    representations: {
      fromHex: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message: '510b1e68ffffffff1400000064000000',
        signature:
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
      },
    },
  },
  {
    error: 'Expected messageTimestamp to be non-negative, but got -1.',
    representations: {
      fromHex: {
        publicKey:
          '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
        message: 'ffffffff010000001400000064000000',
        signature:
          'ed9bd23b91b20bc7946b330ad7a95bc0073f451c965f8cbde4c921600fbe1bb809b07c488615e511d142c65d530bffa6cb163b06209d0401a04130ff8a769af7',
      },
    },
  },
];
