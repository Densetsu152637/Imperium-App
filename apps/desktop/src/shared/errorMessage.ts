/** Preserve an error's original words, including whitespace. Use plainText for sanitized messages. */
export const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : String(error));
