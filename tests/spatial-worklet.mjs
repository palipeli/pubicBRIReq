#!/usr/bin/env node
// Output worklet of the spatial player (js/worklet.js): every sample
// once and in order, 12 ms fades on pause and seek, all blocks handed back.
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const RATE = 48000, BLOCK = 2048, Q = 128;
let Processor;
const code = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../js/worklet.js"), "utf8");
new Function("registerProcessor", "AudioWorkletProcessor", "sampleRate", code)(
  (name, c) => { if (name === "spatial-out") Processor = c; }, class { constructor() { this.port = { postMessage: (m) => messages.push(m) }; } }, RATE);

const messages = [];
let failed = 0;
const check = (name, ok, extra = "") => { if (!ok) failed++; console.log(`${ok ? "PASS" : "FAIL"} ${name} ${extra}`); };

function setup() {
  messages.length = 0;
  const p = new Processor(), back = [];
  const port = { postMessage: (b) => back.push(b) };
  p.port.onmessage({ data: { port } });
  let next = 1;
  const send = (level) => {
    const b = new Float32Array(2 * BLOCK);
    for (let i = 0; i < BLOCK; i++) { b[i] = level ?? next++; b[BLOCK + i] = -b[i]; }
    port.onmessage({ data: b });
  };
  const run = (samples) => {
    const out = [new Float32Array(samples), new Float32Array(samples)];
    let alive = true;
    for (let i = 0; i < samples; i += Q) alive = p.process([], [out.map((o) => o.subarray(i, i + Q))]);
    return { left: out[0], right: out[1], alive };
  };
  return { p, back, send, run, flush: () => port.onmessage({ data: null }), say: (data) => p.port.onmessage({ data }) };
}
const steps = (x) => { let m = 0; for (let i = 1; i < x.length; i++) m = Math.max(m, Math.abs(x[i] - x[i - 1])); return m; };

{ // in order, over block borders
  const t = setup();
  for (let i = 0; i < 4; i++) t.send();
  check("silent until told to play", t.run(256).left.every((v) => v === 0));
  t.say({ play: true });
  const { left, right } = t.run(3 * BLOCK);
  let ok = true;
  for (let i = 1024; i < left.length; i++) ok &&= left[i] === i + 1 && right[i] === -(i + 1);
  check("samples in order", ok);
  check("blocks handed back", t.back.length === 3);
}
{ // pause and resume
  const t = setup();
  for (let i = 0; i < 6; i++) t.send(1);
  t.say({ play: true });
  t.run(2048);
  t.say({ play: false });
  const pause = t.run(2048).left;
  check("pause fades", steps(pause) < 1 / 500 && pause.at(-1) === 0);
  const held = t.back.length;
  t.run(BLOCK * 3);
  check("nothing is used up while paused", t.back.length === held);
  t.say({ play: true });
  check("resume fades", steps(t.run(2048).left) < 1 / 500);
}
{ // seek: the old blocks go, the new ones start
  const t = setup();
  for (let i = 0; i < 5; i++) t.send(1);
  t.say({ play: true });
  t.run(1024);
  t.flush();
  for (let i = 0; i < 5; i++) t.send(0.5);
  const { left } = t.run(4096);
  check("seek without a click", steps(left) < 1 / 500 && left.at(-1) === 0.5);
  check("old blocks handed back", t.back.length >= 5);
  check("no dropout reported", messages.length === 0);
}
{ // running dry, then on; and the end
  const t = setup();
  t.send(1);
  t.say({ play: true });
  t.run(BLOCK + 256);
  check("dropout reported once", messages.filter((m) => m === "empty").length === 1);
  t.send(1);
  check("starts again from silence", steps(t.run(1024).left) < 1 / 500);
  t.say({ play: false, end: true });
  t.run(1024);
  check("node ends", t.run(Q).alive === false);
}
process.exit(failed ? 1 : 0);
