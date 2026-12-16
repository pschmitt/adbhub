// Run with: node --test src/ansi.test.ts (Node 22.6+ with type stripping)
import assert from "node:assert/strict";
import { test } from "node:test";
import { parseAnsi, stripAnsi } from "./ansi.ts";

test("plain text is one span", () => {
  assert.deepEqual(parseAnsi("hello"), [{ text: "hello", style: {} }]);
});

test("basic colors use the theme palette, reset clears", () => {
  const s = parseAnsi("\x1b[31mERR\x1b[0m ok");
  assert.equal(s[0].style.fg, "var(--ansi-1)");
  assert.deepEqual(s[1], { text: " ok", style: {} });
});

test("bright, bg, bold, dim, italic, underline", () => {
  const s = parseAnsi("\x1b[1;3;4;2;92;41mx");
  assert.deepEqual(s[0].style, {
    bold: true,
    italic: true,
    underline: true,
    dim: true,
    fg: "var(--ansi-10)",
    bg: "var(--ansi-1)",
  });
});

test("256 and truecolor", () => {
  assert.equal(parseAnsi("\x1b[38;5;9mx")[0].style.fg, "var(--ansi-9)");
  assert.equal(parseAnsi("\x1b[38;5;196mx")[0].style.fg, "#ff0000");
  assert.equal(parseAnsi("\x1b[38;5;244mx")[0].style.fg, "#808080");
  assert.equal(parseAnsi("\x1b[38;2;1;2;3mx")[0].style.fg, "#010203");
  assert.equal(parseAnsi("\x1b[48;2;255;0;16mx")[0].style.bg, "#ff0010");
  const s = parseAnsi("\x1b[38;2;1;2;3;1mx")[0].style;
  assert.equal(s.fg, "#010203");
  assert.equal(s.bold, true);
});

test("non-SGR escapes are stripped", () => {
  assert.equal(stripAnsi("a\x1b[2K\x1b[1Gb\x1b[?25lc"), "abc");
  assert.equal(stripAnsi("\x1b]8;;http://x\x07link\x1b]8;;\x07"), "link");
  assert.equal(stripAnsi("\x1b]0;title\x1b\\z"), "z");
  assert.equal(stripAnsi("a\rb\x07"), "ab");
});

test("targeted off codes", () => {
  const s = parseAnsi("\x1b[31;1mA\x1b[39mB\x1b[22mC");
  assert.equal(s[1].style.fg, undefined);
  assert.equal(s[1].style.bold, true);
  assert.equal(s[2].style.bold, false);
});

test("colon truecolor with empty colorspace", () => {
  assert.equal(parseAnsi("\x1b[38:2::10:20:30mx")[0].style.fg, "#0a141e");
});
