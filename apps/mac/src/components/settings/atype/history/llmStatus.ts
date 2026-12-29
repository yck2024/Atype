// What a history entry says about the AI step. Pure, so it can be tested.
import type {
  HistoryEntry,
  HistoryUpdatePayload,
  LlmAttempt,
} from "@/bindings";

export type LlmStatus =
  | { kind: "answered"; attempt: LlmAttempt }
  /** The main model answered after the fallback, asked first, failed. */
  | { kind: "answeredAfterFallback"; attempt: LlmAttempt }
  /** `main` is `null` when the fallback was asked first. */
  | { kind: "fallback"; attempt: LlmAttempt; main: LlmAttempt | null }
  | { kind: "failed" }
  /** The AI's blank answer was used, so there was nothing to paste. */
  | { kind: "empty" }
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
    if (entry.post_processed_text?.trim() === "") return { kind: "empty" };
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

const failedOrFellBack = (attempts: LlmAttempt[]): boolean =>
  attempts.some(
    (a) =>
      a.role === "fallback" || a.error !== null || a.fields_refused !== null,
  );

/** The user's own request parameters were refused on the way to this text. */
export const fieldsRefused = (status: LlmStatus | null): boolean =>
  !!status &&
  "attempt" in status &&
  [status.attempt, status.kind === "fallback" ? status.main : null].some(
    (a) => !!a && a.fields_refused !== null,
  );

/** Same rule as the "Problems only" filter in `atype/attempts.rs`. */
export const isProblem = (entry: HistoryEntry): boolean =>
  failedOrFellBack(entry.llm_attempts);

/** A call other than the one behind the text had a problem. */
export const hadEarlierProblem = (entry: HistoryEntry): boolean =>
  entryCalls(entry).some(
    (c) => c.id !== entry.llm_call_id && failedOrFellBack(c.attempts),
  );

/**
 * The listed entries after a live event. Under "Problems only" a new entry
 * waits for its attempts, which show whether it belongs there. Deleting and
 * starring are applied by the page itself.
 */
export const applyHistoryEvent = (
  entries: HistoryEntry[],
  event: HistoryUpdatePayload,
  problemsOnly: boolean,
): HistoryEntry[] => {
  if (event.action === "added") {
    return problemsOnly ? entries : [event.entry, ...entries];
  }
  if (event.action !== "updated" && event.action !== "annotated") {
    return entries;
  }
  const { entry } = event;
  if (!entry) return entries;
  if (entries.some((e) => e.id === entry.id)) {
    return entries.map((e) => (e.id === entry.id ? entry : e));
  }
  if (!problemsOnly || !isProblem(entry)) return entries;
  return [...entries, entry].sort((a, b) => b.id - a.id);
};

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
