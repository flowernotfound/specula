// ハイライトの確認用の見本（JavaScript）。

import { readFile } from "node:fs/promises";

/**
 * 値を 2 倍にする。
 * @param {number} value 元の値
 * @returns {number} 2 倍にした値
 */
function double(value) {
  return value * 2;
}

const LIMIT = 100;
const topHandler = (x) => x * LIMIT;
let counter = 0;
var legacy = /ab+c/gi.test("abbbc");

class Counter extends EventTarget {
  static instances = 0;
  #secret = 42;

  constructor(start = 0) {
    super();
    this.value = start;
    Counter.instances++;
  }

  get secret() {
    return this.#secret;
  }

  increment(by = 1) {
    this.value += by;
    return this;
  }
}

const shadow = 1;
function useShadow(shadow, other) {
  const inner = shadow + other;
  return (shadow) => shadow + inner;
}

function localFunctions(list, window) {
  const handler = (x) => x + 1;
  const document = list[0];
  const require = list.length;
  const mapped = list.map(handler).map(topHandler);
  return mapped.concat(document, console.log(window, require, handler));
}

function params(first, second = first, ...rest) {
  const [a, b] = [first, second];
  const { x, y: renamed } = { x: a, y: b };
  return x + renamed + rest.length + counter + LIMIT;
}

const arrow = (n) => n > 0 ? `positive ${n}` : `non-positive ${n}`;

const html = String.raw`<div class="a">${arrow(1)}</div>`;
const data = json`{"a": [1, 2, 3], "b": null}`;
const nested = `outer ${`inner ${counter}`} end`;

async function load(path) {
  try {
    const text = await readFile(path, "utf8");
    return JSON.parse(text);
  } catch (error) {
    console.error(error.message);
    return null;
  } finally {
    counter += 1;
  }
}

const view = <div className="box" onClick={() => counter++}>{LIMIT}</div>;

try {
  JSON.parse("{");
} catch {
  counter = 0;
}

label: for (let i = 0; i < 3; i++) {
  if (i === 1) continue label;
}

export default Counter;
export { double, params, load };
