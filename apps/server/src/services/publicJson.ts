interface FeeWithAddress {
  address?: string;
}

const withoutAddress = <T extends FeeWithAddress>(fees: ReadonlyArray<T>): T[] =>
  fees.map((fee) => ({ ...fee, address: undefined }));

/**
 * JSON replacer for everything the server sends: fee amounts are public, the payout addresses are not.
 * A contract record carries its fees twice, once inside the AnyHedge data (itself a JSON string).
 */
export function withoutFeeAddresses(key: string, value: unknown): unknown {
  if (key === 'devFeeOutputs' && Array.isArray(value)) return withoutAddress(value as FeeWithAddress[]);
  if (key === 'contractDataJson' && typeof value === 'string') {
    const data = JSON.parse(value) as { fees?: FeeWithAddress[] };
    return JSON.stringify(data.fees ? { ...data, fees: withoutAddress(data.fees) } : data);
  }
  return value;
}
