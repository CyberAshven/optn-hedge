import { describe, it, expect, beforeAll, beforeEach } from 'vitest';
import { OracleClient } from '../../src/client.js';

import { OracleDataMessage } from '../../src/oracle-data-message.js';
import { OraclePriceMessage } from '../../src/oracle-price-message.js';

import { OraclesResponse } from '../../src/oracle-api-types.js';
import { SSESession, SSEvent } from '../../src/utils/sse-session.js';

const SERVER_URL = 'https://oracles.generalprotocols.com';

describe('OracleClient (Integration)', () => {
  let client: OracleClient;
  let oracles: OraclesResponse['oracles'];
  const minMessageTimestamp = new Date('2025-01-01').getTime() / 1000;
  const maxMessageTimestamp = minMessageTimestamp + 60 * 30;

  beforeAll(async () => {
    client = await OracleClient.from({ baseURL: SERVER_URL });
    oracles = await client.getOracles();
  });

  beforeEach(async () => {
    client = await OracleClient.from({ baseURL: SERVER_URL });
  });

  it('should create an instance of OracleClient', async () => {
    const client = await OracleClient.from({ baseURL: SERVER_URL });

    expect(client).toBeInstanceOf(OracleClient);
  });

  it('should be able to start the client', async () => {
    const sseSession = new SSESession(`${SERVER_URL}/sse/v1/messages`);

    // Create a new OracleClient instance with the SSESession
    const oracleClient = new OracleClient({
      baseURL: SERVER_URL,
      dependencies: {
        sseSession,
      },
      options: {
        sse: {
          url: `${SERVER_URL}/sse/v1/messages`,
        },
      },
    });

    // Make sure the sse session is not connected yet
    expect(sseSession.isConnected()).toBe(false);

    // Start the client
    await oracleClient.start();

    // Make sure the sse session is connected now
    expect(sseSession.isConnected()).toBe(true);
  });

  it('should be able to stop the client', async () => {
    const oracleClient = await OracleClient.from({ baseURL: SERVER_URL });

    // Make sure the sse session is connected now
    expect(oracleClient.isStarted()).toBe(true);

    // Stop the client
    await oracleClient.stop();

    // Make sure the sse session is not connected now
    expect(oracleClient.isStarted()).toBe(false);
  });

  describe('getReadiness', () => {
    it('should should return valid readiness', async () => {
      const readiness = await client.getReadiness();

      // We expect a string to be returned, but have opted not to force specific values with an enum.
      // Instead, just validate its a string and not an error.
      expect(readiness).toBeTypeOf('string');
    });
  });

  describe('getOracles', () => {
    it('should should return valid oracles', async () => {
      const oracles = await client.getOracles();

      expect(oracles).toBeInstanceOf(Array);
      expect(oracles.length).toBeGreaterThan(0);
    });
  });

  describe('getOracleMessages', async () => {
    it('should should return valid oracle messages', async () => {
      const oracleMessages = await client.getOracleMessages({
        publicKey: oracles[0].publicKey,
        minMessageTimestamp,
        maxMessageTimestamp,
      });

      expect(oracleMessages).toBeInstanceOf(Array);
      expect(oracleMessages.length).toBeGreaterThan(0);
      expect(
        oracleMessages.every(
          (message) => message.toHexObject().publicKey === oracles[0].publicKey,
        ),
      ).toBe(true);
      expect(
        oracleMessages.every(
          (message) => message.messageTimestamp >= minMessageTimestamp,
        ),
      ).toBe(true);
      expect(
        oracleMessages.every(
          (message) => message.messageTimestamp <= maxMessageTimestamp,
        ),
      ).toBe(true);
    });

    it('should only return messages with a dataType of -1', async () => {
      const oracleMessages = await client.getOracleMessages({
        publicKey: oracles[0].publicKey,
        minMetadataType: -1,
        maxMetadataType: -1,
        count: 10,
      });

      expect(
        oracleMessages.every((message) => message.dataSequenceOrType === -1),
      ).toBe(true);
    });

    it('should only return 10 messages if the count is set to 10', async () => {
      const oracleMessages = await client.getOracleMessages({
        publicKey: oracles[0].publicKey,
        count: 10,
      });

      expect(oracleMessages.length).toBe(10);
    });
  });

  describe('getMetadataMessages', async () => {
    it('should get valid metadata messages', async () => {
      const metadataMessages = await client.getMetadataMessages({
        count: 10,
      });

      expect(metadataMessages).toBeInstanceOf(Array);
      expect(metadataMessages.length).toBeGreaterThan(0);
    });

    it('should only return metadata messages for a specific oracle when publicKey is set', async () => {
      const oracles = await client.getOracles();

      const metadataMessages = await client.getMetadataMessages({
        publicKey: oracles[0].publicKey,
      });

      expect(
        metadataMessages.every(
          (message) => message.toHexObject().publicKey === oracles[0].publicKey,
        ),
      ).toBe(true);
    });

    it('should only return 10 metadata messages if the count is set to 10', async () => {
      const metadataMessages = await client.getMetadataMessages({
        count: 10,
      });

      expect(metadataMessages.length).toBe(10);
    });
  });

  describe('getPriceGraphImage', async () => {
    it('should get valid price graph image', async () => {
      const priceGraphImage = await client.getPriceGraphImage({
        publicKey: oracles[0].publicKey,
        minMessageTimestamp,
        maxMessageTimestamp,
      });

      expect(priceGraphImage).toBeTypeOf('string');
      expect(priceGraphImage.length).toBeGreaterThan(0);
    });
  });

  describe('getPriceGraphData', async () => {
    it('should get valid price graph data', async () => {
      const priceGraphData = await client.getPriceGraphData({
        publicKey: oracles[0].publicKey,
        minMessageTimestamp,
        maxMessageTimestamp,
        timePeriodGranularity: 'hour',
      });

      expect(priceGraphData).toBeInstanceOf(Array);
      expect(priceGraphData.length).toBeGreaterThan(0);
    });
  });

  describe('getAggregatedPriceGraphData', async () => {
    it('should get valid aggregated price graph data', async () => {
      const aggregatedPriceGraphData = await client.getAggregatedPriceGraphData(
        {
          publicKey: oracles[0].publicKey,
          minMessageTimestamp,
          maxMessageTimestamp,
          aggregationPeriod: 600,
        },
      );

      expect(aggregatedPriceGraphData).toBeInstanceOf(Array);
      expect(aggregatedPriceGraphData.length).toBeGreaterThan(0);
    });
  });

  describe('getRecoveryProgress', async () => {
    it('should get valid recovery progress', async () => {
      const recoveryProgress = await client.getRecoveryProgress({
        publicKey: oracles[0].publicKey,
      });

      expect(recoveryProgress).toBeInstanceOf(Object);
      expect(Object.keys(recoveryProgress).length).toBeGreaterThan(0);
    });
  });

  describe('getMetadataMap', async () => {
    it('should get valid metadata map', async () => {
      const metadataMap = await client.getMetadataMap();

      expect(metadataMap).toBeInstanceOf(Object);
      expect(Object.keys(metadataMap).length).toBeGreaterThan(0);
    });
  });

  describe('SSE', () => {
    it('should receive Oracle Messages from the SSE stream', async () => {
      const message = await new Promise<OracleDataMessage>((resolve) =>
        OracleClient.from({
          baseURL: SERVER_URL,
          options: {
            onMessage: resolve,
          },
        }),
      );

      expect(message).toBeInstanceOf(OracleDataMessage);
    }, 60000);

    it('should receive Price Messages from the SSE stream', async () => {
      const message = await new Promise<OraclePriceMessage>((resolve) =>
        OracleClient.from({
          baseURL: SERVER_URL,
          options: {
            onPriceMessage: resolve,
          },
        }),
      );

      expect(message).toBeInstanceOf(OraclePriceMessage);
    }, 60000);

    it('should call both the price and message callbacks when a message is received', async () => {
      // Create a promise that resolves when both callbacks are called
      const receivedMessages = await new Promise<{
        message: OracleDataMessage;
        price: OraclePriceMessage;
      }>((resolve) => {
        // Track received messages
        const received = {
          message: null as OracleDataMessage | null,
          price: null as OraclePriceMessage | null,
        };

        // Helper to check if both messages are received and resolve
        const checkAndResolve = () => {
          if (received.message && received.price) {
            resolve({
              message: received.message,
              price: received.price,
            });
          }
        };

        // Create client with message handlers
        OracleClient.from({
          baseURL: SERVER_URL,
          options: {
            onMessage: (message) => {
              received.message = message;
              checkAndResolve();
            },
            onPriceMessage: (message) => {
              received.price = message;
              checkAndResolve();
            },
          },
        });
      });

      // Assert both callbacks were called with correct message types
      expect(receivedMessages.message).toBeInstanceOf(OracleDataMessage);
      expect(receivedMessages.price).toBeInstanceOf(OraclePriceMessage);
    }, 60000);

    it('should be able to change the onMessage callback', async () => {
      const client = await OracleClient.from({ baseURL: SERVER_URL });

      const message = await new Promise<OracleDataMessage>((resolve) => {
        client.setOnMessage((message) => {
          resolve(message);
        });
      });

      expect(message).toBeInstanceOf(OracleDataMessage);
    }, 60000);

    it('should be able to change the onPriceMessage callback', async () => {
      const client = await OracleClient.from({ baseURL: SERVER_URL });

      const price = await new Promise<OraclePriceMessage>((resolve) => {
        client.setOnPriceMessage((price) => {
          resolve(price);
        });
      });

      expect(price).toBeInstanceOf(OraclePriceMessage);
    }, 60000);
  });
});

describe('SSE', () => {
  it('should get valid SSE messages', async () => {
    const message = await new Promise<SSEvent>((resolve) => {
      SSESession.from(`${SERVER_URL}/sse/v1/messages`, {
        onMessage: (message) => {
          resolve(message);
        },
      });
    });

    expect(message).toBeDefined();
    expect(message.data).toBeTypeOf('string');
  }, 60000);
});
