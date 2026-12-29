import test from "node:test";
import assert from "node:assert/strict";
import {
  toByteRange,
  verifyWitness,
  isPrecedingConst,
  verifyCallSpelling,
} from "../coordinates.mjs";
import { sourceWitness } from "./helpers.mjs";
test("COORD.CONVERSION unicode scalar, UTF-16 and UTF-8 on CRLF source", () => {
  const source = "A😀é\r\ncall()";
  for (const encoding of ["utf8", "utf16", "unicodeScalar"]) {
    const witness = sourceWitness(source, "é", { encoding });
    assert.deepEqual(toByteRange(source, witness.range), { start: 5, end: 7 });
    assert.deepEqual(verifyWitness(source, witness), { start: 5, end: 7 });
  }
  const after = {
    utf8: { start: 9, end: 13 },
    utf16: { start: 6, end: 10 },
    unicodeScalar: { start: 5, end: 9 },
  };
  for (const encoding of Object.keys(after)) {
    const position = after[encoding];
    assert.deepEqual(toByteRange(source, { encoding, ...position }), {
      start: 9,
      end: 13,
    });
  }
  assert.deepEqual(
    toByteRange(source, { encoding: "utf8", start: 15, end: 15 }),
    { start: 15, end: 15 },
  );
  assert.deepEqual(
    toByteRange(source, { encoding: "utf16", start: 12, end: 12 }),
    { start: 15, end: 15 },
  );
  assert.deepEqual(
    toByteRange(source, { encoding: "unicodeScalar", start: 11, end: 11 }),
    { start: 15, end: 15 },
  );
  assert.throws(
    () => toByteRange(source, { encoding: "utf16", start: 2, end: 3 }),
    /invalidRange/,
  );
  assert.throws(
    () => toByteRange(source, { encoding: "utf8", start: 2, end: 5 }),
    /invalidRange/,
  );
  assert.deepEqual(
    toByteRange("", { encoding: "unicodeScalar", start: 0, end: 0 }),
    { start: 0, end: 0 },
  );
});
test("WITNESS.SPELLING validates separate spelling when calleeRange is null", () => {
  const source = "schedule(handler)";
  const invocation = { start: 0, end: 17 };
  const spelling = sourceWitness(source, "handler", { encoding: "utf16" });
  const call = { range: invocation, calleeRange: null, spelling: "handler" };
  assert.deepEqual(verifyCallSpelling(source, call, spelling), {
    start: 9,
    end: 16,
  });
  assert.equal(call.calleeRange, null);
  assert.throws(
    () => verifyCallSpelling(source, call, null),
    /WITNESS.MISSING/,
  );
  assert.throws(
    () => verifyCallSpelling(source, call, { ...spelling, text: "other" }),
    /WITNESS.BYTES/,
  );
  assert.throws(
    () => verifyCallSpelling(source, call, sourceWitness(source, "schedule")),
    /WITNESS.BYTES/,
  );
  assert.throws(
    () =>
      verifyCallSpelling(source, call, {
        ...spelling,
        range: { encoding: "utf16", start: 9, end: 17 },
      }),
    /WITNESS.BYTES/,
  );
  assert.throws(
    () =>
      verifyCallSpelling(
        source,
        { ...call, range: { start: 0, end: 8 } },
        spelling,
      ),
    /WITNESS.CONTAINMENT/,
  );
  assert.deepEqual(verifyWitness(source, spelling, { within: invocation }), {
    start: 9,
    end: 16,
  });
  assert.throws(
    () =>
      verifyWitness(
        source,
        { ...spelling, text: "other" },
        { within: invocation },
      ),
    /WITNESS.BYTES/,
  );
  assert.throws(
    () => verifyWitness(source, spelling, { within: { start: 0, end: 8 } }),
    /WITNESS.CONTAINMENT/,
  );
});
test("COORD.INVALID_UTF8 rejects malformed exact source bytes", () => {
  assert.throws(
    () =>
      toByteRange(Buffer.from([0xff]), { encoding: "utf8", start: 0, end: 1 }),
    /not valid for encoding utf-8/,
  );
});
test("COORD.CACHE mutated caller buffers and evicted sources convert afresh", () => {
  const range = { encoding: "utf16", start: 1, end: 2 };
  const buffer = Buffer.from("aé");
  assert.deepEqual(toByteRange(buffer, range), { start: 1, end: 3 });
  buffer.write("bc", 1, "utf8");
  assert.equal(buffer.toString("utf8"), "abc");
  assert.deepEqual(toByteRange(buffer, range), { start: 1, end: 2 });
  assert.deepEqual(toByteRange("aé", range), { start: 1, end: 3 });

  const sources = Array.from({ length: 20 }, (_, i) => `${"é".repeat(i)}x`);
  const expected = (i) => ({ start: 2 * i, end: 2 * i + 1 });
  for (const [i, source] of sources.entries()) {
    const at = { encoding: "utf16", start: i, end: i + 1 };
    assert.deepEqual(toByteRange(source, at), expected(i));
  }
  for (const [i, source] of sources.entries()) {
    const at = { encoding: "utf16", start: i, end: i + 1 };
    assert.deepEqual(toByteRange(source, at), expected(i), `source ${i}`);
  }
});
test("only the `const` of a variable may be before its declaration", () => {
  const entry = (text, field = "header.modifiers[0]") => ({
    field,
    witness: { range: { encoding: "utf8", start: 0, end: 5 }, text },
  });
  const row = (kind, language) => ({ kind, document: { language } });
  const word = { start: 0, end: 5 };
  const within = { start: 6, end: 11 };
  const variable = row("variable", "typescript");
  assert.ok(isPrecedingConst(variable, entry("const"), word, within));
  for (const [declaration, witness, range] of [
    [variable, entry("async"), word],
    [variable, entry("const", "header.bases[0]"), word],
    [variable, entry("const"), { start: 12, end: 17 }],
    [row("function", "typescript"), entry("const"), word],
    [row("variable", "rust"), entry("const"), word],
  ])
    assert.ok(!isPrecedingConst(declaration, witness, range, within));
});
