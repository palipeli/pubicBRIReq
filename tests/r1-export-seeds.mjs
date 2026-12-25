// R1 seed exporter: extracts the embedded data assets (ASH catalog,
// speaker targets) from their current JS sources into JSON seeds under
// native/app-core/seeds/, which the Rust gen-assets binary compiles to
// rkyv archives (native/app-core/assets/*.rkyv).
//
// Re-run after regenerating js/ash-catalog.js or editing speaker targets
// in js/targets-and-state.js, then rebuild app-core.
//
// Usage: node tests/r1-export-seeds.mjs
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const OUT = path.join(ROOT, "native", "app-core", "seeds");
fs.mkdirSync(OUT, { recursive: true });

// --- Catalog: pure consts, evaluate directly --------------------------------
{
  const ctx = {};
  vm.createContext(ctx);
  const src = fs.readFileSync(path.join(ROOT, "js", "ash-catalog.js"), "utf8");
  vm.runInContext(src + ";globalThis.__o = { ASH_BUILTIN_SPACES, ASH_BUILTIN_DATASET_TUPLES };", ctx);
  const seed = {
    spaces: ctx.__o.ASH_BUILTIN_SPACES,
    dummy: ctx.__o.ASH_BUILTIN_DATASET_TUPLES.dummy,
    human: ctx.__o.ASH_BUILTIN_DATASET_TUPLES.human,
  };
  fs.writeFileSync(path.join(OUT, "catalog.json"), JSON.stringify(seed));
  console.log(`catalog.json: ${seed.spaces.length} spaces, ${seed.dummy.length} dummy + ${seed.human.length} human datasets`);
}

// --- Targets: extract literals from targets-and-state.js --------------------
const tsSrc = fs.readFileSync(path.join(ROOT, "js", "targets-and-state.js"), "utf8");

function extractLiteral(anchor) {
  const start = tsSrc.indexOf(anchor);
  if (start < 0) throw new Error(`anchor not found: ${anchor}`);
  let i = tsSrc.indexOf("{", start);
  if (tsSrc.slice(start, i).includes("[")) i = tsSrc.indexOf("[", start);
  // For array anchors the literal starts at '['; for object anchors at '{'.
  const open = tsSrc[i];
  const close = open === "{" ? "}" : "]";
  let depth = 0, inStr = null, esc = false;
  for (let j = i; j < tsSrc.length; j++) {
    const c = tsSrc[j];
    if (inStr) {
      if (esc) esc = false;
      else if (c === "\\") esc = true;
      else if (c === inStr) inStr = null;
      continue;
    }
    if (c === '"' || c === "'") inStr = c;
    else if (c === open) depth++;
    else if (c === close) {
      depth--;
      if (depth === 0) return tsSrc.slice(i, j + 1);
    }
  }
  throw new Error(`unterminated literal after: ${anchor}`);
}

const evalLiteral = (text) => vm.runInNewContext(`(${text})`, Object.create(null));
const boundsMatch = tsSrc.match(/const TARGET_BOUNDS_DB = ([\d.]+);/);
if (!boundsMatch) throw new Error("TARGET_BOUNDS_DB not found");
const boundsDb = Number(boundsMatch[1]);

const rawTargets = evalLiteral(extractLiteral("const SPEAKER_TARGETS = {"));
const targets = Object.values(rawTargets).map((t) => {
  if (typeof t.evalAt === "function") {
    // Classify formula targets numerically (the rkyv kind must reproduce
    // the JS function exactly): flat-0, or a*log2(f/1000) tilt.
    const probe = [20, 100, 1000, 7777, 20000];
    const vals = probe.map((f) => t.evalAt(f));
    if (vals.every((v) => v === 0)) return { id: t.id, label: t.label, kind: "flat" };
    const a = vals[2] === 0 ? (vals[4] - vals[0]) / (Math.log2(20000 / 1000) - Math.log2(20 / 1000)) : NaN;
    const ok = probe.every((f, i) => Math.abs(vals[i] - a * Math.log2(Math.max(1e-3, f) / 1000)) < 1e-12);
    if (!ok || !isFinite(a)) throw new Error(`unclassifiable evalAt target: ${t.id}`);
    return { id: t.id, label: t.label, kind: "tilt", db_per_oct: a };
  }
  return { id: t.id, label: t.label, kind: "points", points: t.points.map((p) => [p.f, p.db]) };
});
const seed = {
  bounds_db: boundsDb,
  default_15_band_freqs: evalLiteral(extractLiteral("const DEFAULT_15_BAND_FREQS = [")),
  unity_baseline: evalLiteral(extractLiteral("const UNITY_PASS_THROUGH_BASELINE = [")).map((p) => [p.f, p.db]),
  targets,
};
fs.writeFileSync(path.join(OUT, "targets.json"), JSON.stringify(seed));
console.log(`targets.json: bounds=${boundsDb}, ${targets.length} targets (${targets.map((t) => `${t.id}:${t.kind}`).join(", ")})`);
