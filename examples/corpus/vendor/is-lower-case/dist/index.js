/**
 * Returns a boolean indicating whether the string is lower case.
 */
export function isLowerCase(input, locale) {
    return (input.toLocaleLowerCase(locale) === input &&
        input !== input.toLocaleUpperCase(locale));
}
//# sourceMappingURL=index.js.map