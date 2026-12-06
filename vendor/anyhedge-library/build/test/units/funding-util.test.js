import { AnyHedgeManager } from '../../lib/index.js';
import { loadDefaultContractData } from '../test-util.js';
import { estimateInputSize, estimateInputSizeP2PKH, calculateRequiredFundingSatoshis } from '../../lib/util/funding-util.js';
// NOTE: Estimation of input sizes takes the full input structure from a transction into account:
// 32b for the previous output hash
//  4b for the previous output index
//  Xb for the unlocking script length varint
//  Yb for the unlocking script content (which for P2PKH is <PUSH_X><SIGNATURE><PUSH_X><PUBLIC_KEY>)
//  4b for the sequence number
// Schnorr P2PKH unlocking script should result in 32+4+1+(1+65+1+33)+4 = 141
const SCHNORR_P2PKH_INPUT_SIZE = 141n;
const SCHNORR_P2PKH_UNLOCKING_SCRIPT = '419c9df51db7b926f65f0ef7f5d61a4afd9b5432da6ce251865e82d807c903f6e6a1e40b1b94152de24fbafff327659b715f9275a3b2c851f3edeea0207ca0d3f94121021f4ecae3582a9d2dd2da7cc2194d5b19dbbe4a1b49ebb42e023b3eb62c603948';
// Ecdsa 71b (low r, low s) P2PKH unlocking script should result in 32+4+1+(1+71+1+33)+4 = 147
const ECDSA_71B_INPUT_SIZE = 147n;
const ECDSA_71B_UNLOCKING_SCRIPT = '47304402202c6124896541b380718cf304488307940a8530dbf8bd8e050055ac9b5a1b696902202381aa55143b489968fff18c8867ea70e3eacdeba241854286cc2fba3e5b6f53412102901e7e748ec0e4d84df6565a18e598c247a9441974561d4ca336318357bfa50d';
// Ecdsa 71b (high r, low s) P2PKH unlocking script should result in 32+4+1+(1+72+1+33)+4 = 148
const ECDSA_72B_INPUT_SIZE = 148n;
const ECDSA_72B_UNLOCKING_SCRIPT = '4830450221008e653e0d9a54b83ec2e3e242968202b3bc6d835358fa38ee7d83916876b53e12022035363177dafcaed6b87ce262634af29b8f87b493c5e7029460408e741007ebf04121037fc73d84b863756999e3ee5d9da548a07412c4d930985ef8442426db5689cf22';
// Extract the public key and signature from the unlocking script above.
const ECDSA_72B_PUBLIC_KEY = '30450221008e653e0d9a54b83ec2e3e242968202b3bc6d835358fa38ee7d83916876b53e12022035363177dafcaed6b8';
const ECDSA_72B_SIGNATURE = 'e262634af29b8f87b493c5e7029460408e741007ebf04121037fc73d84b863756999e3ee5d9da548a07412c4d930985ef8442426db5689cf22';
// Set up two fake P2SH unlocking scripts used to test large and small script sizes.
const FAKE_SMALL_P2SH_UNLOCKING_SCRIPT = '00112233445566778899AABBCCDDEEFF';
const FAKE_LARGE_P2SH_UNLOCKING_SCRIPT = '00112233445566778899AABBCCDDEEFF'.repeat(32);
// For ease of reading, set up constants matching required input satoshis in the default case.
// NOTE: This number have not been manually verified, but can at least be used to determine correct directionality.
const DEFAULT_REQUIRED_SATOSHIS = 599990318n;
// Calculate additional cost of using the large script above.
// NOTE: This is the input script size, plus additional fixed parts, minus the P2PKH input size constant.
const ADDITIONAL_REQUIRED_SATOSHIS_PER_FAKE_LARGE_P2SH_UNLOCKING_SCRIPT = 407n;
// Set up a contract manager provider
const loadContractManager = function () {
    // Set up instance of AnyHedgeManager
    const manager = new AnyHedgeManager();
    return manager;
};
describe('estimateInputSize()', () => {
    test('Correctly estimates the input size for a provided unlockingscript', async () => {
        const estimatedSchnorrSize = estimateInputSize(SCHNORR_P2PKH_UNLOCKING_SCRIPT);
        const estimatedEcdsaSmallSize = estimateInputSize(ECDSA_71B_UNLOCKING_SCRIPT);
        const estimatedEcdsaLargeSize = estimateInputSize(ECDSA_72B_UNLOCKING_SCRIPT);
        expect(estimatedSchnorrSize).toEqual(SCHNORR_P2PKH_INPUT_SIZE);
        expect(estimatedEcdsaSmallSize).toEqual(ECDSA_71B_INPUT_SIZE);
        expect(estimatedEcdsaLargeSize).toEqual(ECDSA_72B_INPUT_SIZE);
    });
});
describe('estimateInputSizeP2PKH()', () => {
    test('Correctly estimates the input size for a provided signature and public key', async () => {
        const estimatedP2pkhSize = estimateInputSizeP2PKH(ECDSA_72B_PUBLIC_KEY, ECDSA_72B_SIGNATURE);
        expect(estimatedP2pkhSize).toEqual(ECDSA_72B_INPUT_SIZE);
    });
});
describe('calculateRequiredFundingSatoshis()', () => {
    test('Correctly estimates the required funding satoshis using default parameters', async () => {
        const manager = loadContractManager();
        const contractData = await loadDefaultContractData(manager);
        const requiredFundingSatoshis = calculateRequiredFundingSatoshis(contractData);
        expect(requiredFundingSatoshis).toEqual(DEFAULT_REQUIRED_SATOSHIS);
    });
    test('Correctly estimates the required funding satoshis using one or more P2PKH unlocking scripts', async () => {
        const manager = loadContractManager();
        const contractData = await loadDefaultContractData(manager);
        const requiredFundingSatoshisP2pkh1 = calculateRequiredFundingSatoshis(contractData, ECDSA_72B_UNLOCKING_SCRIPT);
        const requiredFundingSatoshisP2pkh2 = calculateRequiredFundingSatoshis(contractData, ECDSA_72B_UNLOCKING_SCRIPT, ECDSA_72B_UNLOCKING_SCRIPT);
        expect(requiredFundingSatoshisP2pkh1).toEqual(DEFAULT_REQUIRED_SATOSHIS);
        expect(requiredFundingSatoshisP2pkh2).toEqual(DEFAULT_REQUIRED_SATOSHIS);
    });
    test('Correctly estimates the required funding satoshis using one or more small P2SH unlocking scripts', async () => {
        const manager = loadContractManager();
        const contractData = await loadDefaultContractData(manager);
        // NOTE: this exercises the compatibility clause that estimated input sizes should not be smaller than P2PKH_INPUT_SIZE.
        const requiredFundingSatoshisSmall1 = calculateRequiredFundingSatoshis(contractData, FAKE_SMALL_P2SH_UNLOCKING_SCRIPT, ECDSA_72B_UNLOCKING_SCRIPT);
        const requiredFundingSatoshisSmall2 = calculateRequiredFundingSatoshis(contractData, FAKE_SMALL_P2SH_UNLOCKING_SCRIPT, FAKE_SMALL_P2SH_UNLOCKING_SCRIPT);
        expect(requiredFundingSatoshisSmall1).toEqual(DEFAULT_REQUIRED_SATOSHIS);
        expect(requiredFundingSatoshisSmall2).toEqual(DEFAULT_REQUIRED_SATOSHIS);
    });
    test('Correctly estimates the required funding satoshis using one or more large P2SH unlocking scripts', async () => {
        const manager = loadContractManager();
        const contractData = await loadDefaultContractData(manager);
        const requiredFundingSatoshisLarge1 = calculateRequiredFundingSatoshis(contractData, FAKE_LARGE_P2SH_UNLOCKING_SCRIPT, ECDSA_72B_UNLOCKING_SCRIPT);
        const requiredFundingSatoshisLarge2 = calculateRequiredFundingSatoshis(contractData, FAKE_LARGE_P2SH_UNLOCKING_SCRIPT, FAKE_LARGE_P2SH_UNLOCKING_SCRIPT);
        expect(requiredFundingSatoshisLarge1).toEqual(DEFAULT_REQUIRED_SATOSHIS + (1n * ADDITIONAL_REQUIRED_SATOSHIS_PER_FAKE_LARGE_P2SH_UNLOCKING_SCRIPT));
        expect(requiredFundingSatoshisLarge2).toEqual(DEFAULT_REQUIRED_SATOSHIS + (2n * ADDITIONAL_REQUIRED_SATOSHIS_PER_FAKE_LARGE_P2SH_UNLOCKING_SCRIPT));
    });
});
//# sourceMappingURL=funding-util.test.js.map