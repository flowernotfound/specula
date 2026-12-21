// ハイライトの確認用の見本（TypeScript）。

import type { Readable } from "node:stream";

export interface Shape {
  readonly kind: "circle" | "square";
  area(): number;
}

type Pair<A, B = A> = [A, B];
type Mapped<T> = { [K in keyof T]?: T[K] };

enum Direction {
  Up = 1,
  Down,
}

abstract class Base<T extends object> implements Shape {
  protected constructor(public readonly kind: Shape["kind"], private data: T) {}
  abstract area(): number;
  describe(): string {
    return `${this.kind}: ${this.area().toFixed(2)}`;
  }
}

class Circle extends Base<{ r: number }> {
  constructor(r: number) {
    super("circle", { r });
  }
  area(): number {
    return Math.PI * this.data.r ** 2;
  }
}

const topHandler = (x: number): number => x * 2;

function localFunctions(list: number[], window: number): number[] {
  const handler = (x: number): number => x + 1;
  const document = list[0];
  const mapped = list.map(handler).map(topHandler);
  return mapped.concat(document, console.log(window, handler));
}

function identity<T>(value: T): T {
  return value;
}

function sum(values: number[], start: number = 0): number {
  const total = values.reduce((acc: number, v: number) => acc + v, start);
  return total;
}

function guard(value: unknown): value is string {
  return typeof value === "string";
}

const shadow = 1;
function useShadow(shadow: number, other: number): (n: number) => number {
  const inner = shadow + other;
  return (shadow: number) => shadow + inner;
}

declare module "virtual" {
  export const answer: number;
}

namespace Util {
  export const version = "1.0";
}

const tuple: Pair<string, number> = ["a", 1];
const optional = tuple?.[0] ?? "none";
const assertion = (identity<unknown>(tuple) as Pair<string, number>)[1]!;
const stream: Readable | null = null;

/** 非同期の読み込み。 */
export async function read(stream: Readable): Promise<string> {
  let out = "";
  for await (const chunk of stream) {
    out += String(chunk);
  }
  return out;
}

export default Circle;
