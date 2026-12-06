// Import library for parsing hex strings.
import { hexToBin } from '@bitauth/libauth';

/**
 * Available metadata types that can be defined by an oracle operator.
 *
 * NOTE: The number is the type's index in the METADATA_TYPES map.
 */
export type OracleMetadata = {
  OPERATOR_NAME: string; // -1
  OPERATOR_WEBSITE: string; // -2
  RELAY_SERVER: string; // -3
  STARTING_TIMESTAMP: number; // -4
  ENDING_TIMESTAMP: number; // -5
  ATTESTATION_SCALING: number; // -6
  ATTESTATION_PERIOD: number; // -7
  OPERATOR_HASH: string; // -8
  SOURCE_NAME: string; // -51
  SOURCE_WEBSITE: string; // -52
  SOURCE_NUMERATOR_UNIT_NAME: string; // -53
  SOURCE_NUMERATOR_UNIT_CODE: string; // -54
  SOURCE_HASH: string; // -55
  SOURCE_DENOMINATOR_UNIT_NAME: string; // -56
  SOURCE_DENOMINATOR_UNIT_CODE: string; // -57
};

// The metadata map is a map of public keys to the metadata for the oracle.
// NOTE: Partial is used here as we can not guarantee all fields will be present.
export type OracleMetadataMap = {
  [publicKey: string]: Partial<OracleMetadata>;
};

/**
 * Single field type from the METADATA_TYPES map in OracleProtocol.
 */
export type MetadataType =
  (typeof OracleProtocol.METADATA_TYPES)[keyof typeof OracleProtocol.METADATA_TYPES];

/**
 * Oracle Protocol Constants
 * @namespace
 */
export const OracleProtocol = {
  /**
   * Oracle protocol identifier to use in OP_RETURN outputs.
   *
   * NOTE: We prefix our messages with this identifier when compiled to a BCH VM compatible format.
   *
   * @see https://github.com/CyberAshven/optn-hedge/blob/main/vendor/priceoracle-library/lib/protocol.ts?ref_type=heads#L11
   */
  IDENTIFIER: hexToBin('71808079'),

  /** The minimum message length in bytes of an oracle message, assuming the content of the message is exactly 1 byte large. */
  MINIMUM_MESSAGE_LENGTH: 12,

  // Map of metadata name and types.
  // The types (or values in the below hash) correspond to the dataSequenceOrType attribute of the oracle message
  // or metadataType attribute of a parsed metadata message
  METADATA_TYPES: {
    '-1': {
      name: 'OPERATOR_NAME',
      description: 'Human readable name of the operator of the oracle',
      format: 'string',
    },
    '-2': {
      name: 'OPERATOR_WEBSITE',
      description: 'Link to more information on the operator of the oracle',
      format: 'string',
    },
    '-3': {
      name: 'RELAY_SERVER',
      description:
        "Link to relay server where this oracle's messages can be acquired",
      format: 'string',
    },
    '-4': {
      name: 'STARTING_TIMESTAMP',
      description:
        'Unix timestamp at which users can expect the oracle to start reliably producing price messages',
      format: 'Number',
    },
    '-5': {
      name: 'ENDING_TIMESTAMP',
      description:
        'Unix timestamp at which users can expect the oracle to stop reliably producing price messages',
      format: 'Number',
    },
    '-6': {
      name: 'ATTESTATION_SCALING',
      description:
        'Scaling value that the source price was multiplied by in order to retain precision when stored as an integer in oracle messages',
      format: 'Number',
    },
    '-7': {
      name: 'ATTESTATION_PERIOD',
      description:
        'How often the oracle creates a price message in milliseconds',
      format: 'Number',
    },
    '-8': {
      name: 'OPERATOR_HASH',
      description: 'Sha256 hash of the policy referenced by OPERATOR_WEBSITE',
      format: 'string',
    },
    '-51': {
      name: 'SOURCE_NAME',
      description: 'Human readable name of the data source the oracle observes',
      format: 'string',
    },
    '-52': {
      name: 'SOURCE_WEBSITE',
      description: 'Link to more information on the data source the oracle',
      format: 'string',
    },
    '-53': {
      name: 'SOURCE_NUMERATOR_UNIT_NAME',
      description: 'Human readable name of the original source data numerator',
      format: 'string',
    },
    '-54': {
      name: 'SOURCE_NUMERATOR_UNIT_CODE',
      description:
        'Short code of the original source data numerator (Commonly ISO-4217 currency codes, but not required)',
      format: 'string',
    },
    '-55': {
      name: 'SOURCE_HASH',
      description: 'Sha256 hash of the policy referenced by SOURCE_WEBSITE',
      format: 'string',
    },
    '-56': {
      name: 'SOURCE_DENOMINATOR_UNIT_NAME',
      description:
        'Human readable name of the original source data denominator',
      format: 'string',
    },
    '-57': {
      name: 'SOURCE_DENOMINATOR_UNIT_CODE',
      description:
        'Short code of the original source data denominator (Commonly ISO-4217 currency codes, but not required)',
      format: 'string',
    },
  } as const,
};
