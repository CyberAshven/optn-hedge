import type { ContractMetadata, ContractParameters, ContractFee, SimulationOutput, ContractData, ContractFunding, ContractVersion, UnsignedTransactionProposal, SignedTransactionProposal, ParsedSettlementData, AnyHedgeManagerConfig, ContractRegistrationParameters, ContractCreationParameters, ContractValidationParameters, ContractSettlementParameters, AutomatedPayoutParameters, UnsignedFundingProposal, SignedFundingProposalP2PKH, ContractAutomatedPayout, ContractMaturation, ContractLiquidation, SignedFundingProposal } from './interfaces/index.js';
import type { NetworkProvider, Transaction } from 'cashscript';
import { Contract } from 'cashscript';
/**
 * Class that manages AnyHedge contract operations, such as creation, validation, and payout of AnyHedge contracts.
 */
export declare class AnyHedgeManager {
    contractVersion: ContractVersion;
    serviceScheme: string;
    serviceDomain: string;
    servicePort: number;
    networkProvider: NetworkProvider;
    authenticationToken?: string;
    get serviceUrl(): string;
    /**
     * Initializes an AnyHedge Manager using the specified config options. Note that the `networkProvider` and `electrumCluster`
     * options are mutually exclusive and the `networkProvider` takes precedence. The default network provider automatically
     * connects and disconnects between network requests, so if you need a persistent connection, please use a custom provider.
     *
     * @param {AnyHedgeManagerConfig} config             config object containing configuration options for the AnyHedge Manager.
     *
     * @see {@link https://github.com/CyberAshven/optn-hedge/tree/main/vendor/anyhedge-contracts|AnyHedge contracts repository} for a list of contract versions.
     *
     * @example const anyHedgeManager = new AnyHedgeManager({ authenticationToken: '<token>' });
     * @example
     * const config =
     * {
     * 	authenticationToken: '<token>',
     * 	serviceDomain: 'localhost',
     * 	servicePort: 6572,
     * 	serviceScheme: 'http',
     * 	networkProvider: new ElectrumNetworkProvider('mainnet')
     * };
     * const anyHedgeManager = new AnyHedgeManager(config);
     */
    constructor(config?: AnyHedgeManagerConfig);
    /**
     * Request an authentication token from the settlement service. This token
     * is used to authenticate all requests to the settlement services. Only a single
     * token needs to be generated per consuming application.
     *
     * @param name   name to communicate an identity to the settlement service.
     *
     * @throws {Error} if the request failed.
     * @returns a new authentication token
     */
    requestAuthenticationToken(name: string): Promise<string>;
    /**
     * Register an early maturation for a previously registered contract funding.
     *
     * @param contractAddress                contract address to submit funding for.
     * @param settlementMessage              price message used to calculate the early maturation outcome
     * @param settlementSignature            signature for the price message used for validation
     * @param takerSettlementFeeInSatoshis   taker fee that should be moved from the taker to the maker side of the payout
     * @param takerEarlySettlementProposal   signed settlement proposal from the taker
     * @param makerEarlySettlementProposal   signed settlement proposal from the maker
     *
     * @throws {Error} if no authentication token is provided or the authentication token is invalid.
     * @throws {Error} if the API call failed in any way (e.g. the transaction failed to broadcast).
     * @returns transaction hash of the transaction that matured the contract early.
     */
    submitEarlyMaturation(contractAddress: string, settlementMessage: string, settlementSignature: string, takerSettlementFeeInSatoshis: bigint, takerEarlySettlementProposal: SignedTransactionProposal, makerEarlySettlementProposal: SignedTransactionProposal): Promise<string>;
    /**
     * Register a new contract for external management.
     *
     * @param contractAddress            contract address to submit funding for.
     * @param transactionHex             funding transaction as a hex-encoded string.
     * @param [dependencyTransactions]   list of transaction hex strings of transactions that the funding transaction depends on.
     *
     * @throws {Error} if no authentication token is provided or the authentication token is invalid.
     * @throws {Error} if the API call failed in any way (e.g. the transaction failed to broadcast).
     * @returns funding information for the registered contract.
     */
    submitFundingTransaction(contractAddress: string, transactionHex: string, dependencyTransactions?: string[]): Promise<ContractFunding>;
    /**
     * Register a new contract for external management.
     *
     * @param contractRegistrationParameters   object containing the parameters to register this contract.
     * @param optionalServiceFees              optional service fees.
     *
     * @throws {Error} if no authentication token is provided or the authentication token is invalid.
     * @returns contract information for the registered contract.
     */
    registerContractForSettlement(contractRegistrationParameters: ContractRegistrationParameters, optionalServiceFees?: Array<ContractFee>): Promise<ContractData>;
    /**
     * Request an estimate of the Settlement Service Fee based on the given Contract Creation Parameters.
     *
     * @param contractCreationParameters {ContractCreationParameters} The Contract Creation Parameters.
     *
     * @throws {Error} if the API call is unsuccessful.
     * @returns {Promise<bigint>} The estimated Settlement Service Fee.
     */
    estimateServiceFee(contractCreationParameters: ContractCreationParameters): Promise<bigint>;
    /**
     * Request the contract data and status of a contract with the settlement service.
     *
     * @param contractAddress address to retrieve status for
     * @param [privateKeyWIF] private key WIF of one of the contract's parties.
     *
     * @throws {Error} if no authentication token is provided or the authentication token is invalid.
     * @throws {Error} if no private key WIF was provided *and* the authentication token is different than the one used for registration.
     * @throws {Error} if an invalid WIF was provided.
     * @throws {Error} if a private key WIF was provided that does not belong to either of the contract parties.
     * @throws {Error} if no contract is registered at the settlement service for the given address.
     * @throws {Error} if the API call is unsuccessful.
     * @returns the contract data and status of the contract
     */
    getContractStatus(contractAddress: string, privateKeyWIF?: string): Promise<ContractData>;
    /**
     * Validates that a given contract address matches specific contract parameters.
     *
     * @param contractValidationParameters   object containing the parameters to validate this contract.
     *
     * @returns true if the contract address and parameters match, otherwise false.
     */
    validateContract(contractValidationParameters: ContractValidationParameters): Promise<boolean>;
    /**
     * Build and broadcast a custodial mutual redemption transaction with arbitrary transaction details.
     *
     * @param shortPrivateKeyWIF    short's private key WIF.
     * @param longPrivateKeyWIF     long's private key WIF.
     * @param transactionProposal   unsigned transaction proposal for the mutual redemption.
     * @param contractParameters    contract parameters of the relevant contract.
     *
     * @throws {Error} if any of the private key WIF strings is not valid.
     * @throws {Error} if any of the private key WIFs does not belong to a party of the contract.
     * @throws {Error} if the generated transaction could not successfully be broadcasted.
     * @returns transaction ID of the broadcasted mutual redemption transaction.
     */
    custodialMutualArbitraryPayout(shortPrivateKeyWIF: string, longPrivateKeyWIF: string, transactionProposal: UnsignedTransactionProposal, contractParameters: ContractParameters): Promise<string>;
    /**
     * Build and broadcast a custodial mutual redemption transaction that mimics a
     * maturation before the actual maturation timestamp.
     *
     * @param shortPrivateKeyWIF   short's private key WIF.
     * @param longPrivateKeyWIF    long's private key WIF.
     * @param contractFunding      the specific Contract Funding to use in the custodial early maturation.
     * @param settlementPrice      price to use in settlement.
     * @param contractParameters   contract parameters of the relevant contract.
     * @param contractMetadata     contract metadata of the relevant contract.
     *
     * @throws {Error} if any of the private key WIF strings is not valid.
     * @throws {Error} if any of the private key WIFs does not belong to a party of the contract.
     * @throws {Error} if the generated transaction could not successfully be broadcasted.
     * @returns transaction ID of the broadcasted mutual redemption transaction.
     */
    custodialMutualEarlyMaturation({ shortPrivateKeyWIF, longPrivateKeyWIF, contractFunding, contractParameters, contractMetadata, settlementPrice, }: {
        shortPrivateKeyWIF: string;
        longPrivateKeyWIF: string;
        contractFunding: ContractFunding;
        contractParameters: ContractParameters;
        contractMetadata: ContractMetadata;
        settlementPrice: bigint;
    }): Promise<string>;
    /**
     * Build and broadcast a custodial mutual redemption transaction that refunds
     * the contract's funds based on the provided contract metadata. Optionally
     * allows you to provide separate refund addresses. If these are omitted,
     * the mutual redemption public keys are used to receive the refunds.
     *
     * @param shortPrivateKeyWIF     short's private key WIF.
     * @param longPrivateKeyWIF      long's private key WIF.
     * @param contractFunding        the specific Contract Funding to use in the custodial refund.
     * @param contractParameters     contract parameters of the relevant contract.
     * @param contractMetadata       contract metadata of the relevant contract.
     * @param [shortRefundAddress]   short's address to receive the refund.
     * @param [longRefundAddress]    long's address to receive the refund.
     *
     * @throws {Error} if any of the private key WIF strings is not valid.
     * @throws {Error} if any of the private key WIFs does not belong to a party of the contract.
     * @throws {Error} if the generated transaction could not successfully be broadcasted.
     * @returns transaction ID of the broadcasted mutual redemption transaction.
     */
    custodialMutualRefund({ shortPrivateKeyWIF, longPrivateKeyWIF, contractFunding, contractParameters, contractMetadata, shortRefundAddress, longRefundAddress, }: {
        shortPrivateKeyWIF: string;
        longPrivateKeyWIF: string;
        contractFunding: ContractFunding;
        contractParameters: ContractParameters;
        contractMetadata: ContractMetadata;
        shortRefundAddress?: string;
        longRefundAddress?: string;
    }): Promise<string>;
    /**
     * Sign a mutual redemption transaction that mimics a maturation before the
     * actual maturation timestamp. Both parties need to call this function with
     * the same input and settlement price. Both signed transaction proposals must then
     * be passed into the completeMutualRedemption() function to broadcast the transaction.
     *
     * @param privateKeyWIF                      private key WIF of one of the contract's parties.
     * @param contractFunding                    the specific Contract Funding to use in the mutual early maturation.
     * @param settlementPrice                    price to use in settlement.
     * @param contractParameters                 contract parameters of the relevant contract.
     * @param contractMetadata                   contract metadata of the relevant contract.
     * @param [takerSettlementFeeInSatoshis=0]   fee in satoshis that taker pays for the early settlement.
     *
     * @throws {Error} if the private key WIF string is not valid.
     * @throws {Error} if the private key WIF does not belong to a party of the contract.
     * @returns a signed settlement transaction proposal.
     */
    signMutualEarlyMaturation({ privateKeyWIF, contractFunding, contractParameters, contractMetadata, settlementPrice, takerSettlementFeeInSatoshis, }: {
        privateKeyWIF: string;
        contractFunding: ContractFunding;
        contractParameters: ContractParameters;
        contractMetadata: ContractMetadata;
        settlementPrice: bigint;
        takerSettlementFeeInSatoshis?: bigint;
    }): Promise<SignedTransactionProposal>;
    /**
     * Sign a mutual redemption transaction that refunds the contract's funds based on
     * the provided contract metadata. Optionally allows you to provide separate
     * refund addresses. If these are omitted, the mutual redemption public keys
     * are used to receive the refunds. Both parties need to call this function with
     * the same contract funding, contract metadata and refund addresses. Both signed
     * transaction proposals must then be passed into the completeMutualRedemption()
     * function to broadcast the transaction.
     *
     * @param privateKeyWIF          private key WIF of one of the contract's parties.
     * @param contractFunding        the specific Contract Funding to use in the mutual refund.
     * @param contractParameters     contract parameters of the relevant contract.
     * @param contractMetadata       contract metadata of the relevant contract.
     * @param [shortRefundAddress]   short's address to receive the refund.
     * @param [longRefundAddress]    long's address to receive the refund.
     *
     * @throws {Error} if the private key WIF string is not valid.
     * @throws {Error} if the private key WIF does not belong to a party of the contract.
     * @returns a signed refund transaction proposal.
     */
    signMutualRefund({ privateKeyWIF, contractFunding, contractParameters, contractMetadata, shortRefundAddress, longRefundAddress, }: {
        privateKeyWIF: string;
        contractFunding: ContractFunding;
        contractParameters: ContractParameters;
        contractMetadata: ContractMetadata;
        shortRefundAddress?: string;
        longRefundAddress?: string;
    }): Promise<SignedTransactionProposal>;
    /**
     * Sign a mutual redemption transaction proposal with arbitrary transaction details.
     * Both parties need to call this function with the same transaction details.
     * Both signed transaction proposals must then be passed into the
     * completeMutualRedemption() function to broadcast the transaction.
     *
     * @param privateKeyWIF         private key WIF of one of the contract's parties.
     * @param transactionProposal   An unsigned proposal for a transaction.
     * @param contractParameters    contract parameters for the relevant contract.
     *
     * @throws {Error} if the private key WIF string is not valid.
     * @throws {Error} if the private key WIF does not belong to a party of the contract.
     * @throws {Error} if a valid transaction is generated during the preparation.
     * @returns updated transaction proposal with the resolved variables added in.
     */
    signMutualArbitraryPayout(privateKeyWIF: string, transactionProposal: UnsignedTransactionProposal, contractParameters: ContractParameters): Promise<SignedTransactionProposal>;
    /**
     * Complete a mutual redemption by generating a valid transaction from both parties'
     * signed proposals and broadcasting it. Both parties need to generate and sign the same
     * transaction proposal using signMutualEarlyMaturation(), signMutualRefund() or
     * signMutualArbitraryPayout().
     *
     * @param signedProposal1      transaction proposal signed by one of the two parties.
     * @param signedProposal2      transaction proposal signed by the other party.
     * @param contractParameters   contract parameters for the relevant contract.
     *
     * @throws {Error} if any proposal is unsigned.
     * @throws {Error} if the transaction details of both proposals don't match.
     * @throws {Error} if the redemption data lists of the proposals have different lengths.
     * @throws {Error} if both proposals are signed by the same party.
     * @throws {Error} if the generated transaction could not successfully be broadcasted.
     * @returns transaction ID of the broadcasted mutual redemption transaction.
     */
    completeMutualRedemption(signedProposal1: SignedTransactionProposal, signedProposal2: SignedTransactionProposal, contractParameters: ContractParameters): Promise<string>;
    /**
     * Calculate the total satoshis required as input to a collaborative funding transaction.
     * This includes the contract input satoshis, contract safety fees, potential settlement
     * service fees and funding transaction fees. This assumes 2 P2PKH inputs to the funding
     * transaction unless taker or maker lockscripts are provided.
     *
     * @param contractData   contract data for which to calculate funding satoshis
     *
     * @returns total required funding satoshis
     */
    calculateTotalRequiredFundingSatoshis(contractData: ContractData, takerUnlockingScript?: string, makerUnlockingScript?: string): bigint;
    /**
     * Create an unsigned funding proposal.
     * @param contractData              contract data for the proposal
     * @param outpointTransactionHash   outpoint transaction hash of the UTXO for the proposal
     * @param outpointIndex             outpoint index of the UTXO for the proposal
     * @param satoshis                  satoshi amount of the UTXO for the proposal
     * @returns unsigned funding proposal created from the provided data.
     */
    createFundingProposal(contractData: ContractData, outpointTransactionHash: string, outpointIndex: number, satoshis: bigint): UnsignedFundingProposal;
    /**
     * Sign a partial funding transaction for a contract and add the signature and public key to the proposal.
     *
     * @param privateKeyWIF     private key WIF of one of the contract's parties.
     * @param fundingProposal   An unsigned proposal for a contract funding.
     *
     * @throws {Error} if the private key WIF string is not valid.
     * @throws {Error} if a valid transaction is generated during the preparation.
     * @returns updated transaction proposal with the resolved variables added in.
     */
    signFundingProposal(privateKeyWIF: string, fundingProposal: UnsignedFundingProposal): Promise<SignedFundingProposalP2PKH>;
    /**
     * Complete a funding by combining two signed funding proposals and returning the resulting transaction hex.
     *
     * @param signedProposal1   first signed proposal.
     * @param signedProposal2   second signed proposal.
     *
     * @throws {Error} if total provided satoshis is not exactly the total required satoshis.
     * @throws {Error} if the two funding proposals belong to different contracts.
     * @returns transaction ID for the broadcasted funding transaction.
     */
    completeFundingProposal(signedProposal1: SignedFundingProposal, signedProposal2: SignedFundingProposal): Promise<string>;
    /**
     * Liquidates a contract.
     *
     * @param contractLiquidationParameters   object containing the parameters to liquidate this contract.
     *
     * @returns ContractSettlement object containing the details of the liquidation.
     */
    liquidateContractFunding(contractLiquidationParameters: ContractSettlementParameters): Promise<ContractLiquidation>;
    /**
     * Matures a contract.
     *
     * @param contractMaturationParameters   object containing the parameters to mature this contract.
     *
     * @returns ContractSettlement object containing the details of the maturation.
     */
    matureContractFunding(contractMaturationParameters: ContractSettlementParameters): Promise<ContractMaturation>;
    /**
     * Settles a contract (this includes both maturation and liquidation).
     *
     * @param contractSettlementParameters   object containing the parameters to settle this contract.
     *
     * @returns ContractSettlement object containing the details of the settlement.
     */
    settleContractFunding(contractSettlementParameters: ContractSettlementParameters): Promise<ContractAutomatedPayout>;
    /**
     * Redeems the contract with arbitrary numbers.
     *
     * @param automatedPayoutParameters   object containing the parameters to payout this contract.
     *
     * @returns the transaction ID of a successful redemption.
     *
     * @private
     */
    automatedPayout(automatedPayoutParameters: AutomatedPayoutParameters): Promise<string>;
    /**
     * Wrapper that broadcasts a prepared transaction using the CashScript SDK.
     *
     * @param transactionBuilder   fully prepared transaction builder ready to execute its broadcast() function.
     *
     * @returns the transaction ID of a successful transaction.
     *
     * @private
     */
    broadcastTransaction(transactionBuilder: Transaction): Promise<string>;
    /**
     * Retrieve a list of all ContractFunding instances for a contract.
     *
     * @param contractParameters   Contract parameters for the relevant contract.
     *
     * @returns list of contract fundings for a contract.
     */
    getContractFundings(contractParameters: ContractParameters): Promise<ContractFunding[]>;
    /**
     * Simulates contract settlement outcome based on contract parameters, total satoshis in the contract and the redemption price.
     *
     * @param contractParameters   contract parameters including price boundaries.
     * @param fundingSats          total number of satoshis in the UTXO used for this calculation.
     * @param redeemPrice          price (units/BCH) to base the redemption simulation on.
     *
     * @returns simulationOutput   the payout results of the simulation.
     *
     * @private
     */
    calculateSettlementOutcome(contractParameters: ContractParameters, fundingSats: bigint, redeemPrice: bigint): Promise<SimulationOutput>;
    /**
     * Builds a contract instance from contract parameters.
     *
     * @param contractParameters   contract parameters required to build the contract instance.
     *
     * @returns a contract instance.
     *
     * @private
     */
    compileContract(contractParameters: ContractParameters): Promise<Contract>;
    /**
     * Creates a new contract.
     *
     * @note This function compiles unique contracts from source, which is a high-cost action.
     *       You can bypass most of this cost if you don't need the specific contract address,
     *       you don't need the validation done in compilation and don't need the miner fee.
     *
     * @param contractCreationParameters  {ContractCreationParameters}   object containing the parameters to create this contract.
     * @param unsafeOptimization {boolean}   when enable, skips oracle validation, contract compilation and miner fee calculation.
     *
     * @returns {Promise<ContractData>} the contract parameters and metadata.
     */
    createContract(contractCreationParameters: ContractCreationParameters, unsafeOptimization?: boolean): Promise<ContractData>;
    /**
     * Adds a new fee to a set of contract data, allowing services to define their fees before registering with a settlement service.
     *
     * @param contractData   contract data to add a fee to.
     * @param contractFee    the fee to add to the contract data.
     *
     * @returns an updated contractData including the added fee.
     */
    addContractFee(contractData: ContractData, contractFee: ContractFee): Promise<ContractData>;
    /**
     * Parse a settlement transaction to extract as much data as possible, ending up with
     * ContractParameters, ContractSettlement and ContractFunding objects, depending on what data
     * could be retrieved.
     *
     * @param settlementTransactionHex   hex string for the settlement transaction
     *
     * @throws {Error} when the passed transaction hex cannot be parsed by Libauth.
     * @throws {SettlementParseError} if the transaction does not have exactly one input.
     * @throws {SettlementParseError} if the transaction does not have exactly two outputs.
     * @throws {SettlementParseError} if the unlocking script does not include exactly 6 or 10 input parameters.
     * @throws {SettlementParseError} if the redeem script does not match expectations for an AnyHedge contract.
     * @returns ContractParameters, ContractSettlement, and ContractFunding objects. See {@link https://github.com/CyberAshven/optn-hedge/blob/main/vendor/anyhedge-library/examples/parse-settlement-transaction.js|examples/parse-settlement-transaction.js} to inspect the data that this function returns.
     */
    parseSettlementTransaction(settlementTransactionHex: string): Promise<ParsedSettlementData>;
}
//# sourceMappingURL=anyhedge.d.ts.map