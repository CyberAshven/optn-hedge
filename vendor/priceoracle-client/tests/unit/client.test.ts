import { describe, it, expect, vi, beforeEach, Mock, test } from 'vitest';

import { OracleClient } from '../../src/client.js';
import { SSESession } from '../../src/utils/sse-session.js';

import {
  mockReadyResponse,
  mockOraclesResponse,
  mockPricesResponse,
  mockMessagesResponse,
  mockMetadataResponse,
  mockMetadataMapResponse,
  mockPriceGraphImageResponse,
  mockPriceGraphDataResponse,
  mockAggregatedPriceGraphDataResponse,
  mockRecoveryProgressResponse,
} from './fetch.mock.js';

const SERVER_URL = 'https://oracles.generalprotocols.com';

describe('OracleClient (Mocked)', () => {
  let client: OracleClient;
  let mockFetch: Mock;
  const dummyPublicKey = '1234567890';

  const mockFetchResponse = (
    data: unknown,
    contentType = 'application/json',
  ) => {
    mockFetch.mockResolvedValue({
      status: 200,
      ok: true,
      json: vi.fn().mockResolvedValue(data),
      text: vi.fn().mockResolvedValue(data),
      headers: {
        get: vi.fn().mockReturnValue(contentType),
      },
    });
  };

  beforeEach(async () => {
    mockFetch = vi.fn();

    client = new OracleClient({
      baseURL: SERVER_URL,
      dependencies: {
        fetch: mockFetch,
        sseSession: {
          close: vi.fn(),
          connect: vi.fn(),
          setOnMessage: vi.fn(),
        } as unknown as SSESession,
      },
      options: {
        sse: {
          url: `${SERVER_URL}/sse/v1/messages`,
        },
      },
    });
  });

  it('should create an instance of OracleClient', async () => {
    expect(client).toBeInstanceOf(OracleClient);
  });

  describe('getReadiness', () => {
    mockReadyResponse.valid.forEach(async (valid) => {
      test(`should return valid readiness`, async () => {
        mockFetchResponse(valid);

        const readiness = await client.getReadiness();

        expect(readiness).toBe('ready');
      });
    });

    Object.entries(mockReadyResponse.invalid).forEach(
      async ([key, invalid]) => {
        it(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(client.getReadiness()).rejects.toThrow();
        });
      },
    );

    Object.entries(mockReadyResponse.invalid).forEach(
      async ([key, invalid]) => {
        it(`should not throw an error when ${key} if the validate option is set to false`, async () => {
          mockFetchResponse(invalid);

          await expect(
            client.getReadiness({ validate: false }),
          ).resolves.not.toThrow();
        });
      },
    );
  });

  describe('getOracles', () => {
    mockOraclesResponse.valid.forEach(async (valid) => {
      test(`should return valid oracles`, async () => {
        mockFetchResponse(valid);

        const oracles = await client.getOracles();

        expect(oracles).toBeInstanceOf(Array);
      });
    });

    Object.entries(mockOraclesResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(client.getOracles()).rejects.toThrow();
        });
      },
    );

    Object.entries(mockOraclesResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should not throw an error when ${key} if the validate option is set to false`, async () => {
          mockFetchResponse(invalid);

          await expect(
            client.getOracles({ validate: false }),
          ).resolves.not.toThrow();
        });
      },
    );
  });

  describe('getPrices', () => {
    mockPricesResponse.valid.forEach(async (valid) => {
      test(`should return valid prices`, async () => {
        mockFetchResponse(valid);

        const prices = await client.getPrices();

        expect(prices).toBeInstanceOf(Object);
        expect(Object.keys(prices).length).toBeGreaterThan(0);
      });
    });

    Object.entries(mockPricesResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(client.getPrices()).rejects.toThrow();
        });
      },
    );

    Object.entries(mockPricesResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should not throw an error when ${key} if the validate option is set to false`, async () => {
          mockFetchResponse(invalid);

          await expect(
            client.getPrices({}, { validate: false }),
          ).resolves.not.toThrow();
        });
      },
    );
  });

  describe('getOracleMessages', () => {
    mockMessagesResponse.valid.forEach(async (valid) => {
      test(`should return valid oracle messages`, async () => {
        mockFetchResponse(valid);

        const oracleMessages = await client.getOracleMessages({
          publicKey: dummyPublicKey,
        });

        expect(oracleMessages).toBeInstanceOf(Array);
        expect(oracleMessages.length).toBeGreaterThan(0);
      });
    });

    Object.entries(mockMessagesResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(
            client.getOracleMessages({
              publicKey: dummyPublicKey,
            }),
          ).rejects.toThrow();
        });
      },
    );
  });

  describe('getMetadataMessages', () => {
    mockMetadataResponse.valid.forEach(async (valid) => {
      test(`should return valid metadata messages`, async () => {
        mockFetchResponse(valid);

        const metadataMessages = await client.getMetadataMessages();

        expect(metadataMessages).toBeInstanceOf(Array);
      });
    });

    Object.entries(mockMetadataResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(client.getMetadataMessages()).rejects.toThrow();
        });
      },
    );
  });

  describe('getMetadataMap', () => {
    mockMetadataMapResponse.valid.forEach(async (valid) => {
      test(`should return valid metadata map`, async () => {
        mockFetchResponse(valid);

        const metadataMap = await client.getMetadataMap();

        expect(metadataMap).toBeInstanceOf(Object);
      });
    });

    Object.entries(mockMetadataMapResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(client.getMetadataMap()).rejects.toThrow();
        });
      },
    );
  });

  describe('getPriceGraphImage', () => {
    mockPriceGraphImageResponse.valid.forEach(async (valid) => {
      test(`should return valid price graph image`, async () => {
        mockFetchResponse(valid, 'image/svg+xml');

        const priceGraphImage = await client.getPriceGraphImage({
          publicKey: dummyPublicKey,
        });

        expect(priceGraphImage).toBeTypeOf('string');
      });
    });

    Object.entries(mockPriceGraphImageResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid, 'image/svg+xml');

          await expect(
            client.getPriceGraphImage({
              publicKey: dummyPublicKey,
            }),
          ).rejects.toThrow();
        });
      },
    );
  });

  describe('getPriceGraphData', () => {
    mockPriceGraphDataResponse.valid.forEach(async (valid) => {
      test(`should return valid price graph data`, async () => {
        mockFetchResponse(valid);

        const priceGraphData = await client.getPriceGraphData({
          publicKey: dummyPublicKey,
        });

        expect(priceGraphData).toBeInstanceOf(Array);
      });
    });

    Object.entries(mockPriceGraphDataResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(
            client.getPriceGraphData({
              publicKey: dummyPublicKey,
            }),
          ).rejects.toThrow();
        });
      },
    );
  });

  describe('getAggregatedPriceGraphData', () => {
    mockAggregatedPriceGraphDataResponse.valid.forEach(async (valid) => {
      test(`should return valid aggregated price graph data`, async () => {
        mockFetchResponse(valid);

        const aggregatedPriceGraphData =
          await client.getAggregatedPriceGraphData({
            publicKey: dummyPublicKey,
            aggregationPeriod: 600,
            minMessageTimestamp: new Date('2025-01-01').getTime() / 1000,
            maxMessageTimestamp: new Date('2025-01-02').getTime() / 1000,
          });

        expect(aggregatedPriceGraphData).toBeInstanceOf(Array);
      });
    });

    Object.entries(mockAggregatedPriceGraphDataResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(
            client.getAggregatedPriceGraphData({
              publicKey: dummyPublicKey,
              aggregationPeriod: 600,
              minMessageTimestamp: new Date('2025-01-01').getTime() / 1000,
              maxMessageTimestamp: new Date('2025-01-02').getTime() / 1000,
            }),
          ).rejects.toThrow();
        });
      },
    );
  });

  describe('getRecoveryProgress', () => {
    mockRecoveryProgressResponse.valid.forEach(async (valid) => {
      test(`should return valid recovery progress`, async () => {
        mockFetchResponse(valid);

        const recoveryProgress = await client.getRecoveryProgress({
          publicKey: dummyPublicKey,
        });

        expect(recoveryProgress).toBeInstanceOf(Object);
      });
    });

    Object.entries(mockRecoveryProgressResponse.invalid).forEach(
      async ([key, invalid]) => {
        test(`should throw an error when ${key}`, async () => {
          mockFetchResponse(invalid);

          await expect(
            client.getRecoveryProgress({
              publicKey: dummyPublicKey,
            }),
          ).rejects.toThrow();
        });
      },
    );
  });

  describe('setOnMessage', () => {
    it('should be able to set the onMessage callback', async () => {
      const onMessage = vi.fn();
      client.setOnMessage(onMessage);

      expect(client['options'].onMessage).toBe(onMessage);
    });
  });

  describe('setOnPriceMessage', () => {
    it('should be able to set the onPriceMessage callback', async () => {
      const onPriceMessage = vi.fn();
      client.setOnPriceMessage(onPriceMessage);

      expect(client['options'].onPriceMessage).toBe(onPriceMessage);
    });
  });

  describe('setOnMetadataMessage  ', () => {
    it('should be able to set the onMetadataMessage callback', async () => {
      const onMetadataMessage = vi.fn();
      client.setOnMetadataMessage(onMetadataMessage);

      expect(client['options'].onMetadataMessage).toBe(onMetadataMessage);
    });
  });
});
