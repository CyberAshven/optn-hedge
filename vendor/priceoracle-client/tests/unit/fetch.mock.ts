const oracles = [
  {
    publicKey:
      '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
    messageMetrics: {
      maxMessageSequence: 0,
      minMessageTimestamp: 0,
      maxMessageTimestamp: 0,
      availableMessageCount: 0,
      currentPrice: 0,
      oldPrice: 0,
    },
  },
  {
    publicKey:
      '02e6ce8f00ee85fc16154e267873ef250e0fe0cb7d079b0b8e5d90d5fc0de81083',
    messageMetrics: {
      maxMessageSequence: 0,
      minMessageTimestamp: 0,
      maxMessageTimestamp: 0,
      availableMessageCount: 0,
      currentPrice: 0,
      oldPrice: 0,
    },
  },
];

const priceMessages = [
  {
    signature:
      '7f4305fe48435436a9c654ace3a1f2211fcdfc96156c3440f46e14da848f071b3d1b05a392fcbddf2268d6430d56d63343130c5e10a6ac791d014bb0b8392bf4',
    message: 'f3d67567fe6b0e00e66b0e005bfb0400',
    publicKey:
      '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
  },
  {
    signature:
      '2ad624d011a499657e6517eae3564c720d74cc33bb71f0eb34d6ddd5b2b1e11d80168e143cf4fe0911a2f0740389810e5e973e22117b3de9f1f792ee05dad1ec',
    message: 'b7d67567fd6b0e00e56b0e0064fb0400',
    publicKey:
      '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
  },
];

const metadataMessages = [
  {
    signature:
      '06821013833103f7f47a092bccb94c4f8019430cba926ff8d64e4cbea1edb265c45940834a015a801478e359f98175e260acc5d0fc9e494b100a114d8c6c2f7e',
    message: '143614640b000000caffffff434e59',
    publicKey:
      '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
  },
  {
    signature:
      '5c3daa3b2a6a6ee0f5165f32dcd5c01efde24db21007bf491b01826ed19c856509b1e6867c4862e83f1bf87711afcf5abc8f347add1bb83ff8ada6a49c0f7bee',
    message: '143614640a000000cbffffff4368696e657365205975616e',
    publicKey:
      '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
  },
  {
    signature:
      '1260816c39c6c555795a028ca06558629e45bb5654c007d91a9c67878949363757e5e966a1a342d8ae943d5b0fb1b7f0c8670328b6985562062aa67393dd4d1b',
    message: '1436146407000000f9ffffff3630303030',
    publicKey:
      '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
  },
  {
    signature:
      '3e5a84f673297f17d8d2afd3fc0b935d8691bac232d403c12683a19dfb3a12f2a270de55ffc135cba8520170354573a4bb3b2c734c43eedfbb4ce4be803ffd68',
    message: '1436146406000000faffffff313030',
    publicKey:
      '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
  },
];

const oracleMessages = [...priceMessages, ...metadataMessages];

export const mockReadyResponse = {
  valid: ['ready'],
  invalid: {
    'ready is not a string': 200,
    'ready is not a boolean': {
      ready: true,
    },
    'ready is not an array': [],
  },
};

export const mockOraclesResponse = {
  valid: [
    {
      oracles: oracles,
    },
    {
      oracles: [],
    },
  ],
  invalid: {
    'oracles with an extra, invalid key': {
      oracles: [
        {
          invalidKey: 0,
          messageMetrics: {
            maxMessageSequence: 0,
            minMessageTimestamp: 0,
            maxMessageTimestamp: 0,
          },
        },
      ],
    },
    'oracle has an invalid public key': {
      oracles: [
        {
          publicKey: '1324567890abcdef',
          messageMetrics: {
            maxMessageSequence: 0,
            minMessageTimestamp: 0,
            maxMessageTimestamp: 0,
          },
        },
      ],
    },
    'Returned messages instead of oracles': {
      messages: oracleMessages,
    },
    'oracles have duplicate public keys': {
      oracles: [
        {
          publicKey:
            '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
        },
        {
          publicKey:
            '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
        },
      ],
    },
  },
};

export const mockPricesResponse = {
  valid: [
    {
      prices: [
        {
          priceSequence: 0,
          priceValue: 0,
          messageId: 0,
        },
      ],
    },
  ],
  invalid: {
    'invalid message content / invalid hex': {
      prices: [
        {
          priceSequence: 0,
          messageId: 0,
          invalidKey: 0,
        },
      ],
    },
    'prices not an array': {
      prices: {},
    },
    'prices array with invalid content': {
      prices: [100, 200, 300],
    },
  },
};

export const mockMessagesResponse = {
  valid: [
    {
      oracleMessages: oracleMessages,
    },
  ],
  invalid: {
    // Invalid message content / invalid hex
    'invalid message content / invalid hex': {
      oracleMessages: [
        {
          message: 'invalid',
          publicKey: 'invalid',
          signature: 'invalid',
        },
      ],
    },
    // Return messages under an invalid key (messages should be oracleMessages)
    'messages are under an invalid key (messages should be under "oracleMessages")':
      {
        messages: oracleMessages,
      },
    // Return messages with invalid content
    'messages with invalid content': {
      oracleMessages: [
        {
          content: 'invalid',
        },
      ],
    },
    'invalid signature': {
      oracleMessages: [
        {
          signature:
            '3e5a84f673297f17d8d2afd3fc0b935d8691bac232d403c12683a19dfb3a12f2a270de55ffc135cba8520170354573a4bb3b2c734c43eedfbb4ce4be803ffd68',
          message: 'f3d67567fe6b0e00e66b0e005bfb0400',
          publicKey:
            '030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a',
        },
      ],
    },
    // Returned array of objects
    'messages not under oracleMessages key': oracleMessages,
  },
};

export const mockMetadataResponse = {
  valid: [
    {
      oracleMetadata: metadataMessages,
    },
    // Returned empty array
    {
      oracleMetadata: [],
    },
  ],
  invalid: {
    // Returned price messages instead of metadata messages
    'price message instead of metadata message': {
      oracleMetadata: priceMessages,
    },
    // Returned invalid content / invalid hex
    'invalid content / invalid hex': {
      oracleMetadata: [
        {
          signature: 'invalid',
          message: 'invalid',
          publicKey: 'invalid',
        },
      ],
    },
    // Returned valid messages under invalid key
    'valid messages under invalid key': {
      metadata: metadataMessages,
    },
    // Returned array of objects
    'metadata messages not under oracleMetadata key': metadataMessages,
  },
};

export const mockMetadataMapResponse = {
  valid: [
    {
      oracleMetadata: metadataMessages,
    },
    {
      oracleMetadata: [],
    },
    // Make sure metadata messages with an unknown protocol type are ignored
    {
      oracleMetadata: [
        {
          signature:
            '838cce555ddee483db57b367c76505bbcb5cb55bf955c84d56cb56339b6e33e8ec49b778a30e5a60d10d2ca6924cde63c3fccd756898996a2364c15f32351ba6',
          message: 'b5d61c6801000000ecffffff74657374206d657373616765',
          publicKey:
            '03587d9f93796194cfb0b099c10d645d05aaec3b127ef3b0e6b04648ef7f0a5fde',
        },
      ],
    },
  ],
  invalid: {
    'Invalid metadata messages': {
      oracleMetadata: [
        {
          signature: 'invalid',
        },
      ],
    },
    'Invalid metadata types (Should ignore these)': {
      oracleMetadata: [
        {
          signature: 'invalid',
          message: 'invalid',
          publicKey: 'invalid',
        },
      ],
    },
  },
};

export const mockPriceGraphImageResponse = {
  valid: [
    '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="750" height="250" viewBox="0 0 750 250" preserveAspectRatio="none"><polyline points="" fill="none" stroke="#38B6FF" stroke-width="2"/></svg>',
    '<svg></svg>',
  ],
  invalid: {
    'price graph image is not a string': 200,
    'price graph data is returned instead of image': {
      priceGraphData: [
        {
          averagePrice: 100,
          timePeriod: '2025-Jan-01 01',
        },
      ],
    },
  },
};

export const mockPriceGraphDataResponse = {
  valid: [
    {
      priceGraphPoints: [
        { averagePrice: 12994.033333333333, timePeriod: '2025-Jan-01 01' },
        { averagePrice: 12960.283333333333, timePeriod: '2025-Jan-01 02' },
        { averagePrice: 12930.616666666667, timePeriod: '2025-Jan-01 03' },
        { averagePrice: 12920.216666666667, timePeriod: '2025-Jan-01 04' },
      ],
    },
  ],
  invalid: {
    'price graph data is not an array': {},
    'price graph data is not an array of objects': [1, 2, 3],
    'price graph data does not include timePeriod': [
      {
        averagePrice: 100,
      },
    ],
    'price graph data does not include averagePrice': [
      {
        timePeriod: '2025-Jan-01 01',
      },
    ],
  },
};

export const mockAggregatedPriceGraphDataResponse = {
  valid: [
    {
      priceGraphPoints: [
        {
          minimumTimestamp: 1735689645,
          maximumTimestamp: 1735690186,
          averageTimestamp: 1735689915.4,
          minimumPrice: 12944,
          maximumPrice: 12973,
          averagePrice: 12962,
        },
        {
          minimumTimestamp: 1735690246,
          maximumTimestamp: 1735690786,
          averageTimestamp: 1735690516,
          minimumPrice: 12973,
          maximumPrice: 12989,
          averagePrice: 12979,
        },
        {
          minimumTimestamp: 1735690846,
          maximumTimestamp: 1735691386,
          averageTimestamp: 1735691116,
          minimumPrice: 12979,
          maximumPrice: 12989,
          averagePrice: 12984,
        },
        {
          minimumTimestamp: 1735691446,
          maximumTimestamp: 1735691986,
          averageTimestamp: 1735691716,
          minimumPrice: 12972,
          maximumPrice: 12980,
          averagePrice: 12978,
        },
      ],
    },
  ],
  invalid: {
    'price graph data is not an array': {},
    'price graph data is not an array of objects': [1, 2, 3],
    'price graph data does not include minimumTimestamp': [
      {
        maximumTimestamp: 1735690186,
        averageTimestamp: 1735690516,
        minimumPrice: 12973,
        maximumPrice: 12989,
        averagePrice: 12984,
      },
    ],
    'price graph data does not include maximumTimestamp': [
      {
        minimumTimestamp: 1735689645,
        averageTimestamp: 1735689915.4,
        minimumPrice: 12944,
        maximumPrice: 12973,
        averagePrice: 12962,
      },
    ],
    'price graph data does not include averageTimestamp': [
      {
        minimumTimestamp: 1735689645,
        maximumTimestamp: 1735690186,
        minimumPrice: 12944,
        maximumPrice: 12973,
        averagePrice: 12962,
      },
    ],
    'price graph data does not include minimumPrice': [
      {
        minimumTimestamp: 1735689645,
        maximumTimestamp: 1735690186,
        averageTimestamp: 1735689915.4,
        maximumPrice: 12973,
        averagePrice: 12962,
      },
    ],
    'price graph data does not include maximumPrice': [
      {
        minimumTimestamp: 1735689645,
        maximumTimestamp: 1735690186,
        averageTimestamp: 1735689915.4,
        minimumPrice: 12944,
        averagePrice: 12962,
      },
    ],
    'price graph data does not include averagePrice': [
      {
        minimumTimestamp: 1735689645,
        maximumTimestamp: 1735690186,
        averageTimestamp: 1735689915.4,
        minimumPrice: 12944,
        maximumPrice: 12973,
      },
    ],
  },
};

export const mockRecoveryProgressResponse = {
  valid: [
    {
      recoveryProgress: {
        messagesCount: 100,
        maxMessageSequence: 100,
        maxMessageTimestamp: 1735690186,
        recoveryProgressPercent: '50%',
      },
    },
  ],
  invalid: {
    'recovery progress is not an object': 100,
    'recovery progress does not include messagesCount': {
      recoveryProgress: {
        maxMessageSequence: 100,
        maxMessageTimestamp: 1735690186,
        recoveryProgressPercent: '50%',
      },
    },
    'recovery progress does not include maxMessageSequence': {
      recoveryProgress: {
        messagesCount: 100,
        maxMessageTimestamp: 1735690186,
        recoveryProgressPercent: '50%',
      },
    },
    'recovery progress does not include maxMessageTimestamp': {
      recoveryProgress: {
        messagesCount: 100,
        maxMessageSequence: 100,
        recoveryProgressPercent: '50%',
      },
    },
    'recovery progress does not include recoveryProgressPercent': {
      recoveryProgress: {
        messagesCount: 100,
        maxMessageSequence: 100,
        maxMessageTimestamp: 1735690186,
      },
    },
  },
};
