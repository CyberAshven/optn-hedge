import { z } from 'zod/v4';
import { isHex } from '@bitauth/libauth';

// Zod validation schema for a hex string.
export const HexSchema = z.string().refine(isHex, {
  message: 'Hex string must contain only hexadecimal characters',
});

// Zod validation schema for a public key hex string.
export const PublicKeyHexSchema = HexSchema.refine(
  (value) => value.length === 66 || value.length === 130,
  {
    message: 'Public key must be 66 or 130 characters long',
  },
);
