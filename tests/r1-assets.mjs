// R1 oracle gate: the rkyv data assets embedded in vendor/app-core
// (catalog + speaker targets) queried through the extern "C" JSON
// surface must deep-equal their sources: the catalog seed JSON
// (native/app-core/seeds/catalog.json — js/ash-catalog.js was deleted
// in the R7 finale; the served app reads this same surface) and
// js/targets-and-state.js SPEAKER_TARGETS.
//
// Usage: node tests/r1-assets.mjs
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const failures = [];
const check = (name, ok, extra = "") => {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${extra ? " :: " + extra : ""}`);
  if (!ok) failures.push(name);
};
const deepEq = (a, b) => JSON.stringify(a) === JSON.stringify(b);

// --- Expected data: catalog seed JSON + JS targets source --------------------
const seedCatalog = JSON.parse(
  fs.readFileSync(path.join(ROOT, "native", "app-core", "seeds", "catalog.json"), "utf8")
);
const expectedSpaces = seedCatalog.spaces;
const expectedTuples = { dummy: seedCatalog.dummy, human: seedCatalog.human };

const tsSrc = fs.readFileSync(path.join(ROOT, "tests", "reference", "targets-and-state.js"), "utf8");
function extractLiteral(anchor) {
  const start = tsSrc.indexOf(anchor);
  let i = tsSrc.indexOf("{", start);
  if (tsSrc.slice(start, i).includes("[")) i = tsSrc.indexOf("[", start);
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
    else if (c === close && --depth === 0) return tsSrc.slice(i, j + 1);
  }
  throw new Error("unterminated literal");
}
const evalLiteral = (text) => vm.runInNewContext(`(${text})`, Object.create(null));
const expectedTargets = evalLiteral(extractLiteral("const SPEAKER_TARGETS = {"));
const expectedBounds = Number(tsSrc.match(/const TARGET_BOUNDS_DB = ([\d.]+);/)[1]);

// --- Actual data from the app-core binary -------------------------------------
const bytes = fs.readFileSync(path.join(ROOT, "vendor", "app-core", "app-core.wasm"));
const { instance } = await WebAssembly.instantiate(bytes, {});
const ex = instance.exports;
const callJson = (fn, ...extraArgs) => {
  const need = fn(...extraArgs, 0, 0);
  if (!(need > 0)) return { need, value: null };
  const ptr = ex.alloc_bytes(need);
  try {
    const got = fn(...extraArgs, ptr, need);
    const text = new TextDecoder().decode(new Uint8Array(ex.memory.buffer, ptr, got));
    return { need, value: JSON.parse(text) };
  } finally {
    ex.free_bytes(ptr, need);
  }
};

const spaces = callJson(ex.catalog_spaces_json);
check("catalog_spaces_json deep-equals seed spaces", deepEq(spaces.value, expectedSpaces),
  `${spaces.value?.length} vs ${expectedSpaces.length} entries`);

const dummy = callJson(ex.catalog_datasets_json, 0);
check("catalog_datasets_json(0) deep-equals tuples.dummy", deepEq(dummy.value, expectedTuples.dummy),
  `${dummy.value?.length} vs ${expectedTuples.dummy.length} datasets`);
const human = callJson(ex.catalog_datasets_json, 1);
check("catalog_datasets_json(1) deep-equals tuples.human", deepEq(human.value, expectedTuples.human),
  `${human.value?.length} vs ${expectedTuples.human.length} datasets`);

const tg = callJson(ex.targets_json).value;
check("targets bounds_db", tg?.bounds_db === expectedBounds, `${tg?.bounds_db} vs ${expectedBounds}`);
check("targets default_15_band_freqs",
  deepEq(tg?.default_15_band_freqs, evalLiteral(extractLiteral("const DEFAULT_15_BAND_FREQS = ["))));
let targetsOk = Array.isArray(tg?.targets) && tg.targets.length === Object.keys(expectedTargets).length;
for (const [id, spec] of Object.entries(expectedTargets)) {
  const got = tg?.targets?.find((t) => t.id === id);
  if (!got || got.label !== spec.label) { targetsOk = false; console.log(`  target ${id}: missing/label mismatch`); continue; }
  if (typeof spec.evalAt === "function") {
    // JS formula vs Rust kind semantics at probe frequencies.
    const probes = [20, 100, 1000, 7777, 20000];
    const rustVal = (f) => got.kind === "flat" ? 0 : got.db_per_oct * Math.log2(Math.max(1e-3, f) / 1000);
    if (got.kind !== "flat" && got.kind !== "tilt") { targetsOk = false; console.log(`  target ${id}: kind ${got.kind}`); continue; }
    for (const f of probes) {
      if (Math.abs(rustVal(f) - spec.evalAt(f)) > 1e-12) {
        targetsOk = false; console.log(`  target ${id}: evalAt(${f}) ${rustVal(f)} vs ${spec.evalAt(f)}`);
      }
    }
  } else if (got.kind !== "points" || !deepEq(got.points, spec.points.map((p) => [p.f, p.db]))) {
    targetsOk = false; console.log(`  target ${id}: points mismatch`);
  }
}
check(`speaker targets (${Object.keys(expectedTargets).length}) match JS specs`, targetsOk);

console.log(failures.length ? `\n${failures.length} FAIL` : "\nall r1-assets gates passed");
process.exit(failures.length ? 1 : 0);
