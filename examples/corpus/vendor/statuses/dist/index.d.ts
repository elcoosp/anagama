/*!
 * statuses
 * Copyright(c) 2014 Jonathan Ong
 * Copyright(c) 2016 Douglas Christopher Wilson
 * MIT Licensed
 */
/** Status code to message map. */
export declare const message: Partial<Record<number, string>>;
/** List of known status codes. */
export declare const codes: readonly number[];
/** Whether a final response status code forbids a body. */
export declare function isEmpty(code: number): boolean;
/** Whether a status code indicates a redirect. */
export declare function isRedirect(code: number): boolean;
/** Whether a status code indicates a gateway or service failure that may warrant a retry. */
export declare function isRetry(code: number): boolean;
