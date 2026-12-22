import { describe, expect, it } from 'vitest';
import { withoutFeeAddresses } from '../services/publicJson.js';
import { createContractFixture } from './fixtures.js';

describe('public responses', () => {
  it('show what a contract pays in fees but not where to', async () => {
    const { contract } = await createContractFixture();
    expect(contract.devFeeOutputs.length).toBeGreaterThan(0);
    const sent = JSON.stringify({ contracts: [contract] }, withoutFeeAddresses);
    for (const { address } of contract.devFeeOutputs) {
      expect(JSON.stringify(contract)).toContain(address);
      expect(sent).not.toContain(address);
    }
    const [received] = (JSON.parse(sent) as { contracts: Array<typeof contract> }).contracts;
    expect(received.devFeeOutputs.map((fee) => fee.satoshis)).toEqual(
      contract.devFeeOutputs.map((fee) => fee.satoshis),
    );
    expect(received.contractAddress).toBe(contract.contractAddress);
    // Payout addresses of the two traders stay: the settle tool needs them.
    expect(received.shortPayoutAddress).toBe(contract.shortPayoutAddress);
  }, 20_000);
});
