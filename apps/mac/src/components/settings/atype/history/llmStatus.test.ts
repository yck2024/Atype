import assert from "node:assert/strict";
import type { HistoryEntry, LlmAttempt } from "@/bindings";
import {
  applyHistoryEvent,
  entryCalls,
  entryTexts,
  fieldsRefused,
  hadEarlierProblem,
  isProblem,
  llmStatus,
  seconds,
} from "./llmStatus";

const attempt = (over: Partial<LlmAttempt>): LlmAttempt => ({
  call_id: 1,
  timestamp: 0,
  provider_id: "custom",
  model: "m",
  role: "main",
  position: 1,
  duration_ms: 1000,
  limit_ms: 4000,
  error: null,
  http_status: null,
  reason: null,
  fields_refused: null,
  chars: 10,
  path: "command",
  ...over,
});

const entry = (
  attempts: LlmAttempt[],
  over: Partial<HistoryEntry> = {},
): HistoryEntry => ({
  id: 1,
  file_name: "a.wav",
  timestamp: 0,
  saved: false,
  title: "t",
  transcription_text: "raw",
  post_processed_text: null,
  post_process_prompt: null,
  post_process_requested: true,
  pasted_text: null,
  redone: false,
  llm_call_id: 1,
  llm_attempts: attempts,
  ...over,
});

const kind = (attempts: LlmAttempt[]) => llmStatus(entry(attempts))?.kind;
const main = attempt({});
const failedMain = attempt({ error: "timeout" });
const fallback = attempt({ role: "fallback", position: 2 });

// AI off, and old entries: no line.
assert.equal(llmStatus(entry([])), null);
assert.equal(llmStatus(entry([main], { llm_call_id: null })), null);

assert.equal(kind([main]), "answered");
assert.equal(kind([failedMain]), "failed");
assert.equal(kind([attempt({ error: "not_set_up" })]), "notSetUp");
const unusable = attempt({ error: "unusable" });
assert.equal(
  llmStatus(entry([unusable], { post_processed_text: "" }))?.kind,
  "empty",
);
assert.equal(kind([unusable]), "failed");

const afterMain = llmStatus(entry([failedMain, fallback]));
assert.equal(afterMain?.kind, "fallback");
assert.equal(
  afterMain?.kind === "fallback" && afterMain.main?.error,
  "timeout",
);
const first = llmStatus(entry([attempt({ role: "fallback" })]));
assert.equal(first?.kind === "fallback" && first.main, null);
assert.equal(
  kind([
    attempt({ role: "fallback", error: "http" }),
    attempt({ position: 2 }),
  ]),
  "answeredAfterFallback",
);

// The line describes the call behind the text shown, not an older one.
const redone = entry([failedMain, attempt({ call_id: 2 })], { llm_call_id: 2 });
assert.equal(llmStatus(redone)?.kind, "answered");
assert.deepEqual(
  entryCalls(redone).map((c) => c.id),
  [2, 1],
);
// Re-transcribed with AI off: the old attempts stay listed, without a line.
assert.equal(llmStatus(entry([failedMain], { llm_call_id: null })), null);

assert.equal(isProblem(entry([main])), false);
assert.equal(isProblem(redone), true);
assert.equal(isProblem(entry([attempt({ role: "fallback" })])), true);

assert.deepEqual(entryTexts(entry([])), { raw: "raw", pasted: null });
assert.equal(entryTexts(entry([], { post_processed_text: "p" })).pasted, "p");
assert.equal(
  entryTexts(entry([], { post_processed_text: "p", pasted_text: "" })).pasted,
  "",
);

assert.equal(seconds(3), "<0.1");
assert.equal(seconds(1340), "1.3");
assert.equal(seconds(4000), "4");
assert.equal(seconds(12400), "12");

assert.equal(hadEarlierProblem(redone), true);
assert.equal(hadEarlierProblem(entry([failedMain])), false);

// Live events. A new entry waits under "Problems only".
const ids = (list: HistoryEntry[]) => list.map((e) => e.id);
const fine = entry([main], { id: 5 });
const bad = entry([failedMain], { id: 3 });
const listed = [entry([failedMain], { id: 4 }), entry([], { id: 2 })];
const added = { action: "added", entry: fine } as const;
assert.deepEqual(ids(applyHistoryEvent(listed, added, false)), [5, 4, 2]);
assert.deepEqual(ids(applyHistoryEvent(listed, added, true)), [4, 2]);
const annotated = (e: HistoryEntry | null) =>
  ({ action: "annotated", entry: e }) as const;
assert.deepEqual(
  ids(applyHistoryEvent(listed, annotated(bad), true)),
  [4, 3, 2],
);
assert.deepEqual(ids(applyHistoryEvent(listed, annotated(fine), true)), [4, 2]);
assert.deepEqual(ids(applyHistoryEvent(listed, annotated(bad), false)), [4, 2]);
assert.equal(applyHistoryEvent(listed, annotated(null), true), listed);
const changed = entry([main], { id: 2 });
assert.equal(applyHistoryEvent(listed, annotated(changed), false)[1], changed);

// An answer without the user's own parameters is something to look at.
const refused = attempt({ fields_refused: 400 });
assert.equal(kind([refused]), "answered");
assert.equal(isProblem(entry([refused])), true);
assert.equal(fieldsRefused(llmStatus(entry([refused]))), true);
assert.equal(fieldsRefused(llmStatus(entry([main]))), false);
assert.equal(fieldsRefused(llmStatus(entry([failedMain]))), false);
assert.equal(fieldsRefused(null), false);
// The fallback answered, and the main model's parameters were refused.
const mainRefused = attempt({ error: "timeout", fields_refused: 400 });
assert.equal(fieldsRefused(llmStatus(entry([mainRefused, fallback]))), true);
assert.equal(
  hadEarlierProblem(
    entry([refused, attempt({ call_id: 2 })], { llm_call_id: 2 }),
  ),
  true,
);

console.log("llmStatus: all assertions passed");
