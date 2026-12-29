import assert from "node:assert/strict";
import { addExample } from "./addExample";

const low = '{"reasoning_effort":"low"}';

// Into an empty field, the example as it is, laid out to be read.
assert.equal(addExample("", low), '{\n  "reasoning_effort": "low"\n}');
assert.equal(addExample("  \n", low), addExample("", low));
// Into an object: added, and it wins for the names it has.
assert.deepEqual(
  JSON.parse(
    addExample('{"temperature": 0, "reasoning_effort": "high"}', low) ?? "",
  ),
  { temperature: 0, reasoning_effort: "low" },
);
// Text that is not an object is never thrown away.
for (const text of ["{", "[1]", "null", '"x"', "3"]) {
  assert.equal(addExample(text, low), null, text);
}

console.log("addExample: all assertions passed");
