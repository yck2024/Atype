// The extra request parameters field. Pure, so it can be tested; what is
// valid and what gets sent is decided in `atype/request_fields.rs`.

const asObject = (text: string): Record<string, unknown> | null => {
  try {
    const value: unknown = JSON.parse(text);
    return value !== null && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
};

/**
 * The field after an example was tapped: its names added to what is there.
 * `null` when the text is not an object, so that nothing typed is lost.
 */
export const addExample = (text: string, example: string): string | null => {
  const current = text.trim() ? asObject(text) : {};
  const added = asObject(example);
  return current && added
    ? JSON.stringify({ ...current, ...added }, null, 2)
    : null;
};
