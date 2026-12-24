#!/usr/bin/env node
// ash-core WAV codec oracle: wav_info/wav_decode/wav_encode_4ch vs independent
// JS references transcribed from js/brir-fft-and-parsers.js parseWavBuffer
// (generic DataView loop semantics) and js/ash-synthesis.js encode4chWavBuffer.
// Gate: decode exact (f32 bit-equal after documented casts), encode byte-equal.
// Run: node tests/ash-wav.mjs [--scalar]
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const scalar = process.argv.includes("--scalar");
const bytes = readFileSync(join(ROOT, "vendor/ash-core", "ash-core-simd.wasm")); // SIMD-only (--scalar accepted, ignored)
const { instance } = await WebAssembly.instantiate(bytes, {});
const ex = instance.exports;
if (typeof ex.wav_info !== "function") { console.log("FAIL wav exports missing"); process.exit(1); }

function allocWriteU8(arr) {
  const ptr = ex.alloc_bytes(Math.max(8, arr.byteLength));
  new Uint8Array(ex.memory.buffer, ptr, arr.byteLength).set(arr);
  return { ptr, bytes: arr.byteLength };
}
const allocOutF64 = (n) => ({ ptr: ex.alloc_bytes(n * 8), bytes: n * 8 });
const allocOutF32 = (n) => ({ ptr: ex.alloc_bytes(Math.max(8, n * 4)), bytes: Math.max(8, n * 4) });
const free = (a) => ex.free_bytes(a.ptr, a.bytes);

let failures = 0;
function check(name, ok, detail = "") {
  if (!ok) failures++;
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? " — " + detail : ""}`);
}

// ---------- independent JS references ----------
function jsParse(buf) {
  const view = new DataView(buf);
  if (view.byteLength < 44) throw new Error("File is too small to be a valid RIFF WAV.");
  const tag = (o) => String.fromCharCode(view.getUint8(o), view.getUint8(o + 1), view.getUint8(o + 2), view.getUint8(o + 3));
  if (tag(0) !== "RIFF" || tag(8) !== "WAVE") throw new Error("Invalid RIFF/WAVE header.");
  let offset = 12, audioFormat = 1, numChannels = 0, sampleRate = 48000, bitsPerSample = 16, blockAlign = 0, dataOffset = -1, dataSize = 0;
  while (offset + 8 <= view.byteLength) {
    const chunkId = tag(offset);
    const chunkSize = view.getUint32(offset + 4, true);
    const chunkBody = offset + 8;
    if (chunkId === "fmt " && chunkSize >= 16) {
      audioFormat = view.getUint16(chunkBody, true);
      numChannels = view.getUint16(chunkBody + 2, true);
      sampleRate = view.getUint32(chunkBody + 4, true);
      blockAlign = view.getUint16(chunkBody + 12, true);
      bitsPerSample = view.getUint16(chunkBody + 14, true);
      if (audioFormat === 0xfffe && chunkSize >= 40) audioFormat = view.getUint16(chunkBody + 24, true);
    } else if (chunkId === "data") {
      dataOffset = chunkBody;
      dataSize = Math.min(chunkSize, view.byteLength - chunkBody);
      break;
    }
    offset = chunkBody + chunkSize + (chunkSize & 1);
  }
  if (dataOffset < 0 || numChannels < 1) throw new Error("Missing audio data or fmt chunk in WAV file.");
  const bytesPerSample = Math.max(1, bitsPerSample >> 3);
  const frameBytes = blockAlign > 0 ? blockAlign : numChannels * bytesPerSample;
  const numFrames = Math.floor(dataSize / frameBytes);
  const channels = Array.from({ length: numChannels }, () => new Float32Array(numFrames));
  for (let f = 0; f < numFrames; f++) {
    const framePtr = dataOffset + f * frameBytes;
    for (let c = 0; c < numChannels; c++) {
      const ptr = framePtr + c * bytesPerSample;
      let sample = 0.0;
      if (audioFormat === 3 && bitsPerSample === 32) sample = view.getFloat32(ptr, true);
      else if (audioFormat === 3 && bitsPerSample === 64) sample = view.getFloat64(ptr, true);
      else if (audioFormat === 1 && bitsPerSample === 16) sample = view.getInt16(ptr, true) / 32768.0;
      else if (audioFormat === 1 && bitsPerSample === 24) {
        const b0 = view.getUint8(ptr), b1 = view.getUint8(ptr + 1), b2signed = view.getInt8(ptr + 2);
        sample = ((b2signed << 16) | (b1 << 8) | b0) / 8388608.0;
      } else if (audioFormat === 1 && bitsPerSample === 32) sample = view.getInt32(ptr, true) / 2147483648.0;
      else if (audioFormat === 1 && bitsPerSample === 8) sample = (view.getUint8(ptr) - 128) / 128.0;
      else throw new Error(`Unsupported WAV encoding: format=${audioFormat}, bits=${bitsPerSample}`);
      channels[c][f] = sample;
    }
  }
  return { sampleRate, numChannels, numFrames, channels, audioFormat, bitsPerSample };
}

function jsEncode(channels, sampleRate, bitFormat = "32f", clampToUnit = true) {
  const numFrames = channels[0].length, numChannels = 4;
  const isFloat = bitFormat === "32f";
  const bitsPerSample = isFloat ? 32 : 24;
  const bytesPerSample = bitsPerSample >> 3;
  const blockAlign = numChannels * bytesPerSample;
  const dataSize = numFrames * blockAlign;
  const buffer = new ArrayBuffer(44 + dataSize);
  const view = new DataView(buffer);
  const writeStr = (off, str) => { for (let i = 0; i < str.length; i++) view.setUint8(off + i, str.charCodeAt(i)); };
  writeStr(0, "RIFF"); view.setUint32(4, 36 + dataSize, true); writeStr(8, "WAVE");
  writeStr(12, "fmt "); view.setUint32(16, 16, true);
  view.setUint16(20, isFloat ? 3 : 1, true); view.setUint16(22, numChannels, true);
  view.setUint32(24, sampleRate, true); view.setUint32(28, sampleRate * blockAlign, true);
  view.setUint16(32, blockAlign, true); view.setUint16(34, bitsPerSample, true);
  writeStr(36, "data"); view.setUint32(40, dataSize, true);
  let ptr = 44;
  for (let f = 0; f < numFrames; f++) for (let c = 0; c < 4; c++) {
    const rawVal = channels[c][f] || 0.0;
    const val = clampToUnit ? Math.max(-1.0, Math.min(1.0, rawVal)) : rawVal;
    if (isFloat) { view.setFloat32(ptr, val, true); ptr += 4; }
    else {
      const iv = Math.round(val * 8388607.0);
      view.setUint8(ptr, iv & 0xff); view.setUint8(ptr + 1, (iv >> 8) & 0xff); view.setUint8(ptr + 2, (iv >> 16) & 0xff);
      ptr += 3;
    }
  }
  return buffer;
}

// ---------- Rust wrappers ----------
function rustParse(buf) {
  const a = allocWriteU8(new Uint8Array(buf));
  const m = allocOutF64(8);
  const rc = ex.wav_info(a.ptr, a.bytes, m.ptr);
  if (rc !== 0) { free(a); free(m); return { error: rc }; }
  const meta = Array.from(new Float64Array(ex.memory.buffer, m.ptr, 8));
  free(m);
  const [sampleRate, numChannels, numFrames, audioFormat, bits] = meta;
  const code = ex.wav_format_code(audioFormat, bits);
  const out = allocOutF32(numChannels * numFrames);
  const okDec = ex.wav_decode(a.ptr, a.bytes, out.ptr, numFrames, numChannels, meta[5], meta[6], meta[7], code);
  const channels = [];
  for (let c = 0; c < numChannels; c++) channels.push(Float32Array.from(new Float32Array(ex.memory.buffer, out.ptr + c * numFrames * 4, numFrames)));
  free(a); free(out);
  if (!okDec) return { error: -1 };
  return { sampleRate, numChannels, numFrames, channels, audioFormat, bitsPerSample: bits };
}
function rustEncode(channels, sr, isFloat, clamp) {
  const frames = channels[0].length;
  const inPtr = ex.alloc_bytes(16 * frames);
  const flat = new Float32Array(ex.memory.buffer, inPtr, 4 * frames);
  for (let c = 0; c < 4; c++) flat.set(channels[c], c * frames);
  const cap = 44 + frames * (isFloat ? 16 : 12);
  const outPtr = ex.alloc_bytes(cap);
  const n = ex.wav_encode_4ch(inPtr, frames, sr, isFloat ? 1 : 0, clamp ? 1 : 0, outPtr, cap);
  const bytes = new Uint8Array(ex.memory.buffer, outPtr, n).slice();
  ex.free_bytes(inPtr, 16 * frames); ex.free_bytes(outPtr, cap);
  return bytes;
}

// ---------- synthetic WAV builder ----------
function buildWav({ format = 1, bits = 16, channels = 2, rate = 48000, samples, junk = false, extensible = false, dataFirst = false, truncateData = false }) {
  const bps = Math.max(1, bits >> 3);
  const blockAlign = channels * bps;
  const frames = samples.length / channels;
  const dataBytes = frames * blockAlign;
  const fmtSize = extensible ? 40 : 16;
  const junkBytes = junk ? 8 + 3 + 1 : 0; // "JUNK" + odd size 3 + pad
  const total = 12 + junkBytes + (8 + fmtSize) + (8 + dataBytes);
  const buf = new ArrayBuffer(total);
  const v = new DataView(buf);
  const u8 = new Uint8Array(buf);
  const ws = (o, s) => { for (let i = 0; i < s.length; i++) u8[o + i] = s.charCodeAt(i); };
  ws(0, "RIFF"); v.setUint32(4, total - 8, true); ws(8, "WAVE");
  let off = 12;
  const writeFmt = () => {
    ws(off, "fmt "); v.setUint32(off + 4, fmtSize, true);
    v.setUint16(off + 8, extensible ? 0xfffe : format, true);
    v.setUint16(off + 10, channels, true);
    v.setUint32(off + 12, rate, true);
    v.setUint32(off + 16, rate * blockAlign, true);
    v.setUint16(off + 20, blockAlign, true);
    v.setUint16(off + 22, bits, true);
    if (extensible) {
      v.setUint16(off + 24, 22, true); // cbSize
      v.setUint16(off + 26, bits, true); // valid bits
      v.setUint32(off + 28, 0, true); // channel mask
      // subformat GUID: first 2 bytes = real format tag, rest fixed
      v.setUint16(off + 32, format, true);
      u8.set([1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71], off + 34);
    }
    off += 8 + fmtSize;
  };
  const writeData = () => {
    ws(off, "data");
    v.setUint32(off + 4, truncateData ? dataBytes + 1000 : dataBytes, true);
    let p = off + 8;
    for (let f = 0; f < frames; f++) for (let c = 0; c < channels; c++) {
      const s = samples[f * channels + c];
      if (format === 3 && bits === 32) { v.setFloat32(p, s, true); p += 4; }
      else if (format === 3 && bits === 64) { v.setFloat64(p, s, true); p += 8; }
      else if (bits === 16) { v.setInt16(p, s, true); p += 2; }
      else if (bits === 24) { const iv = s; u8[p] = iv & 0xff; u8[p + 1] = (iv >> 8) & 0xff; u8[p + 2] = (iv >> 16) & 0xff; p += 3; }
      else if (bits === 32) { v.setInt32(p, s, true); p += 4; }
      else if (bits === 8) { v.setUint8(p, s); p += 1; }
      else if (bits === 12) { u8[p] = s & 0xff; p += 1; }
    }
    off += 8 + dataBytes;
  };
  if (junk) { ws(off, "JUNK"); v.setUint32(off + 4, 3, true); u8[off + 8] = 1; u8[off + 9] = 2; u8[off + 10] = 3; off += 12; }
  if (dataFirst) { writeData(); writeFmt(); } else { writeFmt(); writeData(); }
  return buf;
}

let seed = 31337;
const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed / 0x40000000 - 1; };

const cases = [
  ["u8 2ch", { bits: 8, samples: [0, 128, 255, 64, 192, 33] }],
  ["i16 4ch", { bits: 16, channels: 4, samples: Array.from({ length: 40 }, () => Math.round(rnd() * 32767)) }],
  ["i24 2ch junk", { bits: 24, junk: true, samples: [0, 8388607, -8388608, 123456, -654321, 1, -1, 4096] }],
  ["i32 1ch", { bits: 32, channels: 1, samples: [0, 2147483647, -2147483648, 1000000000] }],
  ["f32 2ch extensible", { format: 3, bits: 32, extensible: true, samples: [0.5, -0.25, 1.5, -1.5, 0, 1e-30] }],
  ["f64 2ch", { format: 3, bits: 64, samples: [0.1, -0.2, Math.PI, -2.5] }],
  ["i16 truncated data", { bits: 16, truncateData: true, samples: [100, -200, 300, -400] }],
  ["i16 zero frames", { bits: 16, samples: [] }],
  ["unsupported 12bit 0 frames", { bits: 12, samples: [] }], // frames=0: samples/channels=0 -> blockAlign 2*1? bps=1... see below
];
for (const [name, opts] of cases) {
  const buf = buildWav(opts);
  let ref, refErr = null;
  try { ref = jsParse(buf); } catch (e) { refErr = e.message; }
  const got = rustParse(buf);
  if (refErr) {
    check(`parse ${name} (both error)`, !!got.error, `rust rc=${got.error} js="${refErr}"`);
    continue;
  }
  let ok = !got.error && got.sampleRate === ref.sampleRate && got.numChannels === ref.numChannels && got.numFrames === ref.numFrames;
  if (ok) {
    outer: for (let c = 0; c < ref.numChannels; c++) for (let f = 0; f < ref.numFrames; f++) {
      if (!Object.is(got.channels[c][f], ref.channels[c][f])) { ok = false; break outer; }
    }
  }
  check(`parse ${name}`, ok, got.error ? `rc=${got.error}` : `${got.numFrames} frames`);
}
// error cases
{
  const notRiff = new ArrayBuffer(48);
  check("parse not-RIFF (both error)", !!rustParse(notRiff).error);
  const tiny = new ArrayBuffer(20);
  check("parse too-small rc=1", rustParse(tiny).error === 1);
  const dFirst = buildWav({ bits: 16, samples: [1, 2], dataFirst: true });
  let jsErr = null; try { jsParse(dFirst); } catch (e) { jsErr = e.message; }
  check("parse data-before-fmt (both error)", !!rustParse(dFirst).error && !!jsErr, `js="${jsErr}"`);
  const unsup = buildWav({ bits: 12, channels: 2, samples: [10, 20, 30, 40] });
  let jsErr2 = null; try { jsParse(unsup); } catch (e) { jsErr2 = e.message; }
  check("parse unsupported 12bit (both error)", rustParse(unsup).error === 4 && !!jsErr2, `js="${jsErr2}"`);
}
// real file: reference BRIR (24-bit)
{
  const dir = join(ROOT, "test_suite");
  const name = readdirSync(dir).find((f) => f.endsWith(".wav") && f.startsWith("BRIR"));
  const buf = readFileSync(join(dir, name));
  const ab = buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength);
  const t0 = performance.now();
  const ref = jsParse(ab);
  const jsMs = performance.now() - t0;
  const t1 = performance.now();
  const got = rustParse(ab);
  const rustMs = performance.now() - t1;
  let ok = !got.error && got.numFrames === ref.numFrames && got.numChannels === ref.numChannels;
  if (ok) {
    outer: for (let c = 0; c < 4; c++) for (let f = 0; f < ref.numFrames; f++) {
      if (!Object.is(got.channels[c][f], ref.channels[c][f])) { ok = false; break outer; }
    }
  }
  check(`parse real BRIR ${name}`, ok, `${ref.numFrames} frames; JS ${jsMs.toFixed(1)} ms vs Rust ${rustMs.toFixed(1)} ms`);
}
// encode
{
  const frames = 4096;
  const chs = [];
  for (let c = 0; c < 4; c++) {
    const a = new Float32Array(frames);
    for (let f = 0; f < frames; f++) a[f] = rnd() * 1.6 * Math.exp(-f / 1200);
    chs.push(a);
  }
  chs[0][10] = NaN; chs[1][11] = -0; chs[2][12] = 5.0; chs[3][13] = -5.0; chs[0][14] = Infinity; chs[1][15] = -Infinity;
  for (const [name, isFloat, clamp] of [["32f clamp", true, true], ["32f noclamp", true, false], ["24 clamp", false, true], ["24 noclamp", false, false]]) {
    const ref = new Uint8Array(jsEncode(chs, 48000, isFloat ? "32f" : "24", clamp));
    const got = rustEncode(chs, 48000, isFloat, clamp);
    let ok = got.length === ref.length;
    if (ok) for (let i = 0; i < ref.length; i++) if (got[i] !== ref[i]) { ok = false; console.log(`  first diff at byte ${i}: rust=${got[i]} js=${ref[i]}`); break; }
    check(`encode ${name} (${ref.length} B)`, ok);
  }
  // timing: 26424 frames like reference BRIR
  const big = chs.map(() => new Float32Array(26424));
  for (const a of big) for (let f = 0; f < a.length; f++) a[f] = rnd() * 0.5;
  let t0 = performance.now(); jsEncode(big, 48000, "24", true); const jsMs = performance.now() - t0;
  t0 = performance.now(); rustEncode(big, 48000, false, true); const rustMs = performance.now() - t0;
  console.log(`  encode 26424x4 24-bit: JS ${jsMs.toFixed(1)} ms vs Rust ${rustMs.toFixed(1)} ms`);
}

console.log(failures ? `\n${failures} FAILURE(S)` : "\nall ash-wav gates passed");
process.exit(failures ? 1 : 0);
