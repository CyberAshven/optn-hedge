export declare class MissingAuthenticationTokenError extends Error {
    constructor();
}
export declare class IncorrectWIFError extends Error {
    constructor(privateKeyWIF: string);
}
export declare class SettlementParseError extends Error {
    constructor(reason: string);
}
export declare class ErrorWithProblemAndSolutions extends Error {
    constructor(problemSentences: string, potentialSolutionSentences: string);
}
//# sourceMappingURL=errors.d.ts.map