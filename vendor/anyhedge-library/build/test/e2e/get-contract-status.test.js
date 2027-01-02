/* eslint-disable max-nested-callbacks */
import { AnyHedgeManager } from '../../lib/index.js';
import { SHORT_WIF, ORACLE_WIF } from '../fixture/constants.js';
import { registerDefaultContractData } from '../test-util.js';
// This test file requires a settlement-services server running by default at localhost:31157 with token rate limiting off
// NOTE: Though this can be over-ridden using the ENV vars listed below.
// Define service domain, scheme and port to use for a localhost server.
const serviceScheme = process.env.SETTLEMENT_SERVICE_SCHEME || 'http';
const serviceDomain = process.env.SETTLEMENT_SERVICE_DOMAIN || 'localhost';
const servicePort = Number(process.env.SETTLEMENT_SERVICE_PORT) || 31157;
// Set up a manager without a token.
const managerWithoutToken = new AnyHedgeManager({ serviceScheme, serviceDomain, servicePort });
test('cannot request contract data for non-registered address', async () => {
    // Request a valid authentication token.
    const authenticationToken = await managerWithoutToken.requestAuthenticationToken('non-registered address');
    // Create a new manager using the requested token.
    const managerWithToken = new AnyHedgeManager({ authenticationToken, serviceScheme, serviceDomain, servicePort });
    // Use an address that has not been registered with the settlement service yet.
    const unregisteredAddress = 'bitcoincash:pp5s4jpe5pcjnl0ah2qxe7u5mwy63lz8r5ggm8tstg';
    // Try to retrieve contract details for that address and Check that it cannot find the contract.
    await expect(() => managerWithToken.getContractStatus(unregisteredAddress))
        .rejects.toThrowError('Failed to find contract');
});
test('cannot request contract data when different token than in registration', async () => {
    // Request two separate valid tokens.
    const registerToken = await managerWithoutToken.requestAuthenticationToken('register');
    const getStatusToken = await managerWithoutToken.requestAuthenticationToken('getStatus');
    // Create two separate managers with these tokens.
    const registerManager = new AnyHedgeManager({ authenticationToken: registerToken, serviceScheme, serviceDomain, servicePort });
    const getStatusManager = new AnyHedgeManager({ authenticationToken: getStatusToken, serviceScheme, serviceDomain, servicePort });
    // Register a contract with the first token.
    const contractData = await registerDefaultContractData(registerManager);
    // Try to retrieve contract details with the second token Check that the contract details are not returned.
    // NOTE: We use regex to match the start of the error to prevent having to hard-code with the address. The full error is:
    //       Failed to provide contract: this user is not allowed to access the contract with the 'bitcoincash:pw2mplca7xtmtpqtqavy3luhagm7u2e3j7zn2p0lwypaghfd7mpzzf3w7ak5k' address.
    await expect(() => getStatusManager.getContractStatus(contractData.address))
        .rejects.toThrowError(/^Failed to provide contract: this user is not allowed to access the contract with the/);
});
test('cannot request contract data with WIF that is not party to the contract', async () => {
    // Request two separate valid tokens.
    const registerToken = await managerWithoutToken.requestAuthenticationToken('register');
    const getStatusToken = await managerWithoutToken.requestAuthenticationToken('getStatus');
    // Create two separate managers with these tokens.
    const registerManager = new AnyHedgeManager({ authenticationToken: registerToken, serviceScheme, serviceDomain, servicePort });
    const getStatusManager = new AnyHedgeManager({ authenticationToken: getStatusToken, serviceScheme, serviceDomain, servicePort });
    // Register a contract with the first token.
    const contractData = await registerDefaultContractData(registerManager);
    // Try to retrieve contract details with the second token and a WIF string that is not party to the contract.
    // Check that the contract details are not returned.
    await expect(() => getStatusManager.getContractStatus(contractData.address, ORACLE_WIF))
        .rejects.toThrowError('Failed to provide contract');
});
test('can request contract data with token that was used in registration', async () => {
    // Request a valid token.
    const authenticationToken = await managerWithoutToken.requestAuthenticationToken('register');
    // Create a new manager that uses this token.
    const managerWithToken = new AnyHedgeManager({ authenticationToken, serviceScheme, serviceDomain, servicePort });
    // Register a new contract using this token.
    const contractData = await registerDefaultContractData(managerWithToken);
    // Retrieve contract details using the same token.
    const retrievedData = await managerWithToken.getContractStatus(contractData.address);
    // Check that the retrieved data matches the stored data.
    expect(retrievedData).toEqual(contractData);
});
test('can request contract data with WIF that is party to the contract', async () => {
    // Request two separate valid tokens.
    const registerToken = await managerWithoutToken.requestAuthenticationToken('register');
    const getStatusToken = await managerWithoutToken.requestAuthenticationToken('getStatus');
    // Create two separate managers with these tokens.
    const registerManager = new AnyHedgeManager({ authenticationToken: registerToken, serviceScheme, serviceDomain, servicePort });
    const getStatusManager = new AnyHedgeManager({ authenticationToken: getStatusToken, serviceScheme, serviceDomain, servicePort });
    // Register a contract with the first token.
    const contractData = await registerDefaultContractData(registerManager);
    // Retrieve contract details using the second token, but providing a valid WIF of one of the contract's parties.
    const retrievedData = await getStatusManager.getContractStatus(contractData.address, SHORT_WIF);
    // Check that the retrieved data matches the stored data.
    expect(retrievedData).toEqual(contractData);
});
//# sourceMappingURL=get-contract-status.test.js.map