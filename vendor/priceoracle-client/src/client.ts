import {
  ReadinessResponseSchema,
  ReadinessResponse,
  OraclesResponseSchema,
  OraclesResponse,
  PricesRequest,
  PricesResponseSchema,
  PricesResponse,
  MessagesRequest,
  MessagesResponseSchema,
  MetadataMessagesRequest,
  MetadataMessagesResponseSchema,
  PriceGraphImageRequest,
  PriceGraphImageResponseSchema,
  PriceGraphImageResponse,
  PriceGraphDataRequest,
  PriceGraphDataResponseSchema,
  PriceGraphDataResponse,
  AggregatedPriceGraphDataRequest,
  AggregatedPriceGraphDataResponseSchema,
  AggregatedPriceGraphDataResponse,
  RecoveryProgressRequest,
  RecoveryProgressResponseSchema,
  RecoveryProgressResponse,
} from './oracle-api-types.js';

import type { OracleMetadataMap } from './protocol.js';

import type { ZodType } from 'zod/v4';

import { OracleMessage } from './oracle-message.js';
import { OracleMessageHexSchema } from './oracle-packed-message.js';
import { OracleMetadataMessage } from './oracle-metadata-message.js';
import { OraclePriceMessage } from './oracle-price-message.js';

import {
  SSESession,
  type SSESessionOptions,
  type SSEvent,
} from './utils/sse-session.js';

/**
 * Options for HTTP requests (only validation control now).
 */
export type RequestOptions = {
  /** Validate response with Zod schema */
  validate?: boolean;
};

/**
 * Default HTTP request options.
 */
const defaultRequestOptions: RequestOptions = {
  validate: true,
} as const;

/**
 * Options for the Oracle Client.
 */
export type OracleClientOptions = {
  sse: Partial<{ url: string } & SSESessionOptions>;

  onMessage: (message: OracleMetadataMessage | OraclePriceMessage) => void;
  onPriceMessage: (message: OraclePriceMessage) => void;
  onMetadataMessage: (message: OracleMetadataMessage) => void;
};

export type OracleClientDependencies = {
  /**
   * The fetch function to use.
   *
   * NOTE: This is compatible with Browser/Node's native "fetcH" function.
   *       We use this in place of "typeof fetch" so that we can accept non-standard URLs ("url" is a "string" here).
   *       For example, a LibP2P adapter might not use a standardized URL format (and might only include "path").
   *       This would cause a type error as native fetch expects type "URL".
   */
  fetch: (url: string, options: RequestInit) => Promise<Response>;

  /**
   * The SSE client to use.
   */
  sseSession: SSESession;
};

export type OracleClientParams = {
  baseURL: string;
  options: Partial<OracleClientOptions>;
  dependencies: Partial<OracleClientDependencies>;
};

export class OracleClient {
  static async from(...args: ConstructorParameters<typeof OracleClient>) {
    // Create the Oracle Client
    const client = new OracleClient(...args);

    // Start the Oracle Client
    await client.start();

    return client;
  }

  private baseURL: string;
  private options: OracleClientOptions;
  private dependencies: OracleClientDependencies;

  constructor(params: Partial<OracleClientParams> = {}) {
    this.baseURL = params.baseURL || 'https://oracles.generalprotocols.com';

    // Merge the SSE options with the client sse options
    const sseOptions = {
      url: `${this.baseURL}/sse/v1/messages`,
      headers: {
        Accept: 'text/event-stream',
      },
      persistent: true,
      ...(params.options?.sse || {}),
    };

    // Merge the default options with the provided options
    this.options = {
      onMessage: () => {},
      onPriceMessage: () => {},
      onMetadataMessage: () => {},
      ...params.options,

      // The sse options have already been merged, so we will apply these last
      sse: sseOptions,
    };

    // Use default dependencies if not provided
    this.dependencies = {
      fetch: (...args) => fetch(...args),
      sseSession: new SSESession(sseOptions.url, this.options.sse),
      ...params.dependencies,
    };

    // Set the onMessage callback inside the SSE Client to call our onMessage callbacks
    this.setSSEClientOnMessage();
  }

  /**
   * Check if the Oracle Client is started by checking if the SSE client is connected
   *
   * @returns {boolean} True if the Oracle Client is started, false otherwise
   */
  isStarted(): boolean {
    return this.dependencies.sseSession.isConnected();
  }

  /**
   * Set the onMessage callback
   *
   * @param {Function} onMessage - The callback to set
   */
  setOnMessage(
    onMessage: (message: OraclePriceMessage | OracleMetadataMessage) => void,
  ) {
    this.options.onMessage = onMessage;
  }

  /**
   * Set the onPriceMessage callback
   *
   * @param {Function} onPriceMessage - The callback to set
   */
  setOnPriceMessage(onPriceMessage: (message: OraclePriceMessage) => void) {
    this.options.onPriceMessage = onPriceMessage;
  }

  /**
   * Set the onMetadataMessage callback
   *
   * @param {Function} onMetadataMessage - The callback to set
   */
  setOnMetadataMessage(
    onMetadataMessage: (message: OracleMetadataMessage) => void,
  ) {
    this.options.onMetadataMessage = onMetadataMessage;
  }

  async start() {
    await this.dependencies.sseSession.connect();
  }

  async stop() {
    await this.dependencies.sseSession.close();
  }

  // ---- Endpoint Methods ----
  /**
   * Check server readiness
   * Endpoint: /ready
   *
   * @param {RequestOptions} options - The request options
   * @returns {Promise<ReadinessResponse>} The readiness response
   */
  async getReadiness(
    options: RequestOptions = defaultRequestOptions,
  ): Promise<ReadinessResponse> {
    return this.request('ready', {}, ReadinessResponseSchema, options);
  }

  /**
   * List available oracles
   * Endpoint: /api/v1/oracles
   *
   * @param {RequestOptions} options - The request options
   * @returns {Promise<OraclesResponse>} The oracles response
   */
  async getOracles(
    options: RequestOptions = defaultRequestOptions,
  ): Promise<OraclesResponse['oracles']> {
    const response = await this.request(
      'api/v1/oracles',
      {},
      OraclesResponseSchema,
      options,
    );

    return response.oracles;
  }

  /**
   * Fetch recent prices
   * Endpoint: /api/v1/prices
   *
   * @param {PricesRequest} params - The request parameters
   * @param {RequestOptions} options - The request options
   * @returns {Promise<PricesResponse>} The prices response
   */
  async getPrices(
    params: PricesRequest = {},
    options: RequestOptions = defaultRequestOptions,
  ): Promise<PricesResponse['prices']> {
    const response = await this.request(
      'api/v1/prices',
      params,
      PricesResponseSchema,
      options,
    );

    return response.prices;
  }

  /**
   * Fetch oracle messages for a given publicKey
   * Endpoint: /api/v1/oracleMessages
   *
   * @param {MessagesRequest} params - The request parameters
   * @param {RequestOptions} options - The request options
   * @returns {Promise<Array<OracleMetadataMessage | OraclePriceMessage>>} The oracle messages
   */
  async getOracleMessages(
    params: MessagesRequest,
    options: RequestOptions = defaultRequestOptions,
  ): Promise<Array<OracleMetadataMessage | OraclePriceMessage>> {
    const response = await this.request(
      'api/v1/oracleMessages',
      params,
      MessagesResponseSchema,
      options,
    );

    return response.oracleMessages.map((message) =>
      OracleMessage.from({
        signature: message.signature,
        message: message.message,
        publicKey: message.publicKey,
      }),
    );
  }

  /**
   * Fetch metadata messages
   * Endpoint: /api/v1/oracleMetadata
   *
   * @param {MetadataMessagesRequest} params - The request parameters
   * @param {RequestOptions} options - The request options
   * @returns {Promise<Array<OracleMetadataMessage>>} The metadata messages
   */
  async getMetadataMessages(
    params: MetadataMessagesRequest = {},
    options: RequestOptions = defaultRequestOptions,
  ): Promise<Array<OracleMetadataMessage>> {
    const response = await this.request(
      'api/v1/oracleMetadata',
      params,
      MetadataMessagesResponseSchema,
      options,
    );

    return response.oracleMetadata.map((message) =>
      OracleMetadataMessage.fromHexObject({
        signature: message.signature,
        message: message.message,
        publicKey: message.publicKey,
      }),
    );
  }

  /**
   * Fetch a price graph SVG image
   * Endpoint: /art/v0/priceGraphImage
   *
   * @param {PriceGraphImageRequest} params - The request parameters
   * @param {RequestOptions} options - The request options
   * @returns {Promise<PriceGraphImageResponse>} The price graph image response
   */
  async getPriceGraphImage(
    params: PriceGraphImageRequest,
    options: RequestOptions = defaultRequestOptions,
  ): Promise<PriceGraphImageResponse> {
    return this.request(
      'art/v0/priceGraphImage',
      params,
      PriceGraphImageResponseSchema,
      options,
    );
  }

  /**
   * Fetch price graph data points
   * Endpoint: /api/v1/priceGraphPoints
   *
   * @param {PriceGraphDataRequest} params - The request parameters
   * @param {RequestOptions} options - The request options
   * @returns {Promise<PriceGraphDataResponse>} The price graph data response
   */
  async getPriceGraphData(
    params: PriceGraphDataRequest,
    options: RequestOptions = defaultRequestOptions,
  ): Promise<PriceGraphDataResponse['priceGraphPoints']> {
    const response = await this.request(
      'api/v1/priceGraphPoints',
      params,
      PriceGraphDataResponseSchema,
      options,
    );

    return response.priceGraphPoints;
  }

  /**
   * Fetch aggregated price graph data
   * Endpoint: /api/v2/priceGraphPoints
   *
   * @param {AggregatedPriceGraphDataRequest} params - The request parameters
   * @param {RequestOptions} options - The request options
   * @returns {Promise<AggregatedPriceGraphDataResponse>} The aggregated price graph data response
   */
  async getAggregatedPriceGraphData(
    params: AggregatedPriceGraphDataRequest,
    options: RequestOptions = defaultRequestOptions,
  ): Promise<AggregatedPriceGraphDataResponse['priceGraphPoints']> {
    const response = await this.request(
      'api/v2/priceGraphPoints',
      params,
      AggregatedPriceGraphDataResponseSchema,
      options,
    );

    return response.priceGraphPoints;
  }

  /**
   * Fetch recovery progress for an oracle
   * Endpoint: /api/v1/recoveryProgress
   *
   * @param {RecoveryProgressRequest} params - The request parameters
   * @param {RequestOptions} options - The request options
   * @returns {Promise<RecoveryProgressResponse>} The recovery progress response
   */
  async getRecoveryProgress(
    params: RecoveryProgressRequest,
    options: RequestOptions = defaultRequestOptions,
  ): Promise<RecoveryProgressResponse['recoveryProgress']> {
    const response = await this.request(
      'api/v1/recoveryProgress',
      params,
      RecoveryProgressResponseSchema,
      options,
    );

    return response.recoveryProgress;
  }

  /**
   * Fetch the metadata from the oracle and build a map of the metadata
   *
   * @returns {Promise<OracleMetadataMap>} The metadata map
   */
  async getMetadataMap(): Promise<OracleMetadataMap> {
    // Get all the metadata messages (We use a large count to ensure we get all the messages, this is the same as how the oracle-dashboard does it)
    const metadataMessages = await this.getMetadataMessages({
      count: Number.MAX_SAFE_INTEGER,
    });

    // Build the metadata map and return it
    return OracleClient.buildMetadataMap(metadataMessages);
  }

  /**
   * Build a map of the metadata from the metadata messages
   *
   * @param {Array<OracleMetadataMessage>} metadataMessages - The metadata messages
   * @returns {Promise<OracleMetadataMap>} The metadata map
   */
  static buildMetadataMap(
    metadataMessages: Array<OracleMetadataMessage>,
  ): OracleMetadataMap {
    return metadataMessages.reduce(this.updateMetadataMap, {});
  }

  static updateMetadataMap(
    metadataMap: OracleMetadataMap,
    metadataMessage: OracleMetadataMessage,
  ): OracleMetadataMap {
    // Convert the message to a hex string
    const { publicKey } = metadataMessage.toHexObject();

    // If the message is not a known metadata type, don't update the map
    if (!metadataMessage.metadataTypeInfo) {
      return metadataMap;
    }

    // Initialize the object for this public key if it doesn't exist
    if (!metadataMap[publicKey]) {
      metadataMap[publicKey] = {} as OracleMetadataMap;
    }

    // Add the field to the map, converting to a number if the format is "Number"
    if (metadataMessage.metadataTypeInfo.format === 'Number') {
      metadataMap[publicKey][metadataMessage.metadataTypeInfo.name] = parseInt(
        metadataMessage.metadataContent,
      );
    } else {
      metadataMap[publicKey][metadataMessage.metadataTypeInfo.name] =
        metadataMessage.metadataContent;
    }

    return metadataMap;
  }

  // ---- HTTP Helper Methods ----
  /**
   * Build a URL string with query parameters.
   */
  private buildURL(
    path: string,
    params: Record<string, string | number> = {},
  ): string {
    const url = new URL(path, this.baseURL);
    Object.entries(params).forEach(([key, value]) => {
      if (value !== undefined) {
        url.searchParams.set(key, value.toString());
      }
    });
    return url.toString();
  }

  /**
   * Perform a GET request and parse the response based on Content-Type.
   */
  private async get(
    url: string,
    params: Record<string, string | number> = {},
  ): Promise<unknown> {
    const fullUrl = this.buildURL(url, params);
    const response = await this.dependencies.fetch(fullUrl, {});
    if (!response.ok) {
      const error = await response.json();
      throw new Error(
        `HTTP error! status: ${response.status}. ${JSON.stringify(error)}`,
      );
    }
    const contentType = response.headers.get('Content-type') || '';
    if (contentType.includes('image/svg+xml')) {
      return response.text();
    }
    if (contentType.includes('application/json')) {
      return response.json();
    }
    return response.text();
  }

  /**
   * Generic request method with optional Zod validation.
   */
  private async request<R>(
    path: string,
    params: Record<string, string | number> = {},
    schema: ZodType<R>,
    options: RequestOptions = defaultRequestOptions,
  ): Promise<R> {
    const response = await this.get(path, params);
    if (options.validate) {
      return this.parseResponse(response, schema);
    }
    return response as R;
  }

  /**
   * Validate and parse a response against a Zod schema.
   */
  private parseResponse<T>(response: unknown, schema: ZodType<T>): T {
    return schema.parse(response);
  }

  /**
   * Set the onMessage callback inside the SSE Client to call our onMessage callbacks
   */
  private setSSEClientOnMessage() {
    this.dependencies.sseSession.setOnMessage((event: SSEvent) => {
      const { event: publicKey, data: dataString } = event;

      // Parse the data string
      const data = JSON.parse(dataString);

      // Validate the event contains the required data
      const messageData = OracleMessageHexSchema.parse({
        signature: data.signature,
        message: data.message,
        publicKey: publicKey,
      });

      // Create the message from the event data
      const message = OracleMessage.from(messageData);

      // Call the onMessage callback
      this.options.onMessage(message);

      // Call the onPriceMessage callback if the message is a price message
      if (OracleMessage.isPriceMessage(message)) {
        this.options.onPriceMessage(message);
      }

      // Call the onMetadataMessage callback if the message is a metadata message
      if (OracleMessage.isMetadataMessage(message)) {
        this.options.onMetadataMessage(message);
      }
    });
  }
}
