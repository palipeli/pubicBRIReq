/** Static Tailwind build (replaces the Play CDN runtime).
 * Content scans the HTML, the two JS files and the ui-core sources, which
 * assign many class strings at runtime (className = "..."), so generated utility coverage must come
 * from source text, not just initial DOM. Rebuild via css/build.sh whenever
 * class strings change; tests/perf-idle.py + the DOM class audit in the
 * 2026-12-24 round-2 notes guard against missing utilities. */
/** @type {import('tailwindcss').Config} */
module.exports = {
  content: ["./index.html", "./js/*.js", "./native/ui-core/src/**/*.rs"],
  theme: {},
  plugins: [],
};
