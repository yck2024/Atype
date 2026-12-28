// What a history entry says about the AI step. Pure, so it can be tested.
import type { HistoryEntry, LlmAttempt } from "@/bindings";

export type LlmStatus =
  | { kind: "answered"; attempt: LlmAttempt }
  /** The main model answered after the fallback, asked first, failed. */
  | { kind: "answeredAfterFallback"; attempt: LlmAttempt }
  /** `main` is `null` when the fallback was asked first. */
  | { kind: "fallback"; attempt: LlmAttempt; main: LlmAttempt | null }
  | { kind: "failed" }
  | { kind: "notSetUp" };

export interface AttemptCall {
  id: number;
  attempts: LlmAttempt[];
}

/** The calls of an entry: the one behind its text first, then older ones. */
export const entryCalls = (entry: HistoryEntry): AttemptCall[] => {
  const calls = new Map<number, LlmAttempt[]>();
  for (const attempt of entry.llm_attempts) {
    calls.set(attempt.call_id, [
      ...(calls.get(attempt.call_id) ?? []),
      attempt,
    ]);
  }
  return [...calls]
    .map(([id, attempts]) => ({
      id,
      attempts: [...attempts].sort((a, b) => a.position - b.position),
    }))
    .sort(
      (a, b) =>
        Number(b.id === entry.llm_call_id) -
          Number(a.id === entry.llm_call_id) || b.id - a.id,
    );
};

/** The status of the text shown; `null` when the AI step did not run for it. */
export const llmStatus = (entry: HistoryEntry): LlmStatus | null => {
  const call = entryCalls(entry).find((c) => c.id === entry.llm_call_id);
  if (!call) return null;
  const { attempts } = call;
  const answered = attempts.find((a) => a.error === null);
  if (!answered) {
    return attempts.every((a) => a.error === "not_set_up")
      ? { kind: "notSetUp" }
      : { kind: "failed" };
  }
  const before = attempts.filter((a) => a.position < answered.position);
  if (answered.role === "fallback") {
    return {
      kind: "fallback",
      attempt: answered,
      main: before.find((a) => a.role === "main") ?? null,
    };
  }
  return before.length > 0
    ? { kind: "answeredAfterFallback", attempt: answered }
    : { kind: "answered", attempt: answered };
};

/** Same rule as the "Problems only" filter in `atype/attempts.rs`. */
export const isProblem = (entry: HistoryEntry): boolean =>
  entry.llm_attempts.some((a) => a.role === "fallback" || a.error !== null);

/**
 * The raw transcription and the text that was pasted. `pasted` is `null` when
 * it was not kept (an older entry without an AI result).
 */
export const entryTexts = (
  entry: HistoryEntry,
): { raw: string; pasted: string | null } => ({
  raw: entry.transcription_text,
  pasted: entry.pasted_text ?? entry.post_processed_text,
});

/** "1.3", "12"; very quick failures read "<0.1". */
export const seconds = (ms: number): string => {
  if (ms < 100) return "<0.1";
  const value = ms / 1000;
  return value < 10
    ? String(Math.round(value * 10) / 10)
    : String(Math.round(value));
};
