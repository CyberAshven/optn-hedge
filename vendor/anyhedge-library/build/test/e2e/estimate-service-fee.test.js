/* eslint-disable max-nested-callbacks */
import { AnyHedgeManager } from '../../lib/index.js';
import { TAKER_SIDE, MAKER_SIDE, DEFAULT_NOMINAL_UNITS, DEFAULT_HIGH_LIQUIDATION_PRICE_MULTIPLIER, DEFAULT_START_PRICE, SHORT_ADDRESS, LONG_ADDRESS, SHORT_PUBKEY, LONG_PUBKEY, ORACLE_PUBKEY, ORACLE_WIF, START_TIMESTAMP, DEFAULT_VOLATILITY_PROTECTION, DEFAULT_DURATION } from '../fixture/constants.js';
// Import utility function to handle oracle data.
import { OracleData } from '@generalprotocols/price-oracle';
// Import LibAuth function to convert bin to hex.
import { binToHex } from '@bitauth/libauth';
// This test file requires a settlement-services server running by default at localhost:31157 with token rate limiting off
// NOTE: Though this can be over-ridden using the ENV vars listed below.
// Define service domain, scheme and port to use for a localhost server.
const serviceScheme = process.env.SETTLEMENT_SERVICE_SCHEME || 'http';
const serviceDomain = process.env.SETTLEMENT_SERVICE_DOMAIN || 'localhost';
const servicePort = Number(process.env.SETTLEMENT_SERVICE_PORT) || 31157;
// Set up a manager without a token.
const managerWithoutToken = new AnyHedgeManager({ serviceScheme, serviceDomain, servicePort });
const VALID_ORACLE_MESSAGE = await OracleData.createPriceMessage(Number(START_TIMESTAMP), 1, 1, Number(DEFAULT_START_PRICE));
const VALID_ORACLE_SIGNATURE = await OracleData.signMessage(VALID_ORACLE_MESSAGE, ORACLE_WIF);
const validContractCreationParameters = {
    takerSide: TAKER_SIDE,
    makerSide: MAKER_SIDE,
    oraclePublicKey: ORACLE_PUBKEY,
    shortPayoutAddress: SHORT_ADDRESS,
    longPayoutAddress: LONG_ADDRESS,
    nominalUnits: DEFAULT_NOMINAL_UNITS,
    startingOracleMessage: binToHex(VALID_ORACLE_MESSAGE),
    startingOracleSignature: binToHex(VALID_ORACLE_SIGNATURE),
    maturityTimestamp: START_TIMESTAMP + DEFAULT_DURATION,
    highLiquidationPriceMultiplier: DEFAULT_HIGH_LIQUIDATION_PRICE_MULTIPLIER,
    lowLiquidationPriceMultiplier: 1 - DEFAULT_VOLATILITY_PROTECTION,
    enableMutualRedemption: 1n,
    shortMutualRedeemPublicKey: SHORT_PUBKEY,
    longMutualRedeemPublicKey: LONG_PUBKEY,
    isSimpleHedge: 1n,
};
test('cannot estimate service fee given invalid contract creation parameters', async () => {
    // Make the Contract Creation Parameters invalid by setting nominal units to zero.
    const invalidContractCreationParameters = {
        ...validContractCreationParameters,
        nominalUnits: 0,
    };
    // Try to retrieve contract details with the second token Check that the contract details are not returned.
    await expect(() => managerWithoutToken.estimateServiceFee(invalidContractCreationParameters))
        .rejects.toThrow();
});
test('can estimate service fee given valid contract creation parameters', async () => {
    // Estimate the fee given a set of valid contract creation parameters.
    const serviceFee = await managerWithoutToken.estimateServiceFee(validContractCreationParameters);
    // Check that the retrieved data matches the stored data.
    expect(typeof serviceFee).toBe('bigint');
});
//# sourceMappingURL=estimate-service-fee.test.js.map