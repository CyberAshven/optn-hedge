import { z } from 'zod/v4';
import { HexSchema, PublicKeyHexSchema } from './types.js';

// Endpoint: /ready
export const ReadinessResponseSchema = z.string();
export type ReadinessResponse = z.infer<typeof ReadinessResponseSchema>;

// Endpoint: /api/v1/oracles
export const OraclesResponseSchema = z.object({
  oracles: z
    .array(
      z.object({
        publicKey: PublicKeyHexSchema,
        messageMetrics: z
          .object({
            availableMessageCount: z.number(),
            maxMessageSequence: z.number(),
            minMessageTimestamp: z.number(),
            maxMessageTimestamp: z.number(),
            currentPrice: z.number(),
            oldPrice: z.number(),
          })
          .optional(),
      }),
    )
    .refine(
      (oracles) =>
        new Set(oracles.map((oracle) => oracle.publicKey)).size ===
        oracles.length,
      {
        message: 'Oracles must have unique public keys',
      },
    ),
});
export type OraclesResponse = z.infer<typeof OraclesResponseSchema>;

// Endpoint: /api/v1/prices
export const PricesRequestSchema = z.object({
  maxPriceSequence: z.number().optional(),
  limit: z.number().optional(),
});
export type PricesRequest = z.infer<typeof PricesRequestSchema>;

export const PricesResponseSchema = z.object({
  prices: z.array(
    z.object({
      priceSequence: z.number(),
      priceValue: z.number(),
      messageId: z.number().optional(),
    }),
  ),
});
export type PricesResponse = z.infer<typeof PricesResponseSchema>;

// Endpoint: /api/v1/oracleMessages
export const MessagesRequestSchema = z.object({
  minMessageTimestamp: z.number().optional(),
  maxMessageTimestamp: z.number().optional(),
  minMessageSequence: z.number().optional(),
  maxMessageSequence: z.number().optional(),
  minDataSequence: z.number().optional(),
  maxDataSequence: z.number().optional(),
  minMetadataType: z.number().optional(),
  maxMetadataType: z.number().optional(),
  publicKey: PublicKeyHexSchema,
  count: z.number().optional(),
});
export type MessagesRequest = z.infer<typeof MessagesRequestSchema>;

export const MessagesResponseSchema = z.object({
  oracleMessages: z.array(
    z.object({
      message: HexSchema,
      publicKey: PublicKeyHexSchema,
      signature: HexSchema,
    }),
  ),
});
export type MessagesResponse = z.infer<typeof MessagesResponseSchema>;

// Endpoint: /api/v1/oracleMetadata
export const MetadataMessagesRequestSchema = z.object({
  publicKey: PublicKeyHexSchema.optional(),
  maxMessageSequence: z.number().optional(),
  count: z.number().optional(),
});
export type MetadataMessagesRequest = z.infer<
  typeof MetadataMessagesRequestSchema
>;

export const MetadataMessagesResponseSchema = z.object({
  oracleMetadata: z.array(
    z.object({
      publicKey: PublicKeyHexSchema,
      message: HexSchema,
      signature: HexSchema,
    }),
  ),
});
export type MetadataMessagesResponse = z.infer<
  typeof MetadataMessagesResponseSchema
>;

// Endpoint: /art/v0/priceGraphImage
export const PriceGraphImageRequestSchema = z.object({
  // Data Options
  minMessageTimestamp: z.number().optional(),
  maxMessageTimestamp: z.number().optional(),
  timePeriodGranularity: z
    .enum(['minute', 'hour', 'day', 'week', 'month'])
    .optional(),
  publicKey: PublicKeyHexSchema,

  // Image Options
  chartWidth: z.number().optional(),
  chartHeight: z.number().optional(),
  strokeColor: z.string().optional(),
  strokeWidth: z.number().optional(),
});
export type PriceGraphImageRequest = z.infer<
  typeof PriceGraphImageRequestSchema
>;

export const PriceGraphImageResponseSchema = z.string();
export type PriceGraphImageResponse = z.infer<
  typeof PriceGraphImageResponseSchema
>;

// Endpoint: /api/v1/priceGraphPoints
export const PriceGraphDataRequestSchema = z.object({
  minMessageTimestamp: z.number().optional(),
  maxMessageTimestamp: z.number().optional(),
  timePeriodGranularity: z
    .enum(['minute', 'hour', 'day', 'week', 'month'])
    .optional(),
  publicKey: PublicKeyHexSchema,
});
export type PriceGraphDataRequest = z.infer<typeof PriceGraphDataRequestSchema>;

export const PriceGraphDataResponseSchema = z.object({
  priceGraphPoints: z.array(
    z.object({
      averagePrice: z.number(),
      timePeriod: z.string(),
    }),
  ),
});
export type PriceGraphDataResponse = z.infer<
  typeof PriceGraphDataResponseSchema
>;

// Endpoint: /api/v2/priceGraphPoints
export const AggregatedPriceGraphDataRequestSchema = z.object({
  minMessageTimestamp: z.number(),
  maxMessageTimestamp: z.number(),
  aggregationPeriod: z.number(),
  publicKey: PublicKeyHexSchema,
});
export type AggregatedPriceGraphDataRequest = z.infer<
  typeof AggregatedPriceGraphDataRequestSchema
>;

export const AggregatedPriceGraphDataResponseSchema = z.object({
  priceGraphPoints: z.array(
    z.object({
      minimumTimestamp: z.number(),
      maximumTimestamp: z.number(),
      averageTimestamp: z.number(),
      minimumPrice: z.number(),
      maximumPrice: z.number(),
      averagePrice: z.number(),
    }),
  ),
});
export type AggregatedPriceGraphDataResponse = z.infer<
  typeof AggregatedPriceGraphDataResponseSchema
>;

// Endpoint: /api/v1/recoveryProgress
export const RecoveryProgressRequestSchema = z.object({
  publicKey: PublicKeyHexSchema,
});
export type RecoveryProgressRequest = z.infer<
  typeof RecoveryProgressRequestSchema
>;

export const RecoveryProgressResponseSchema = z.object({
  recoveryProgress: z.object({
    messagesCount: z.number(),
    maxMessageSequence: z.number(),
    maxMessageTimestamp: z.number(),
    recoveryProgressPercent: z.string(),
  }),
});
export type RecoveryProgressResponse = z.infer<
  typeof RecoveryProgressResponseSchema
>;
