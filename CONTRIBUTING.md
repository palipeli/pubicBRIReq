# Contributing

Thanks for helping out. Please open an issue before starting large changes.

## Setup

- Serve the repo root: `python3 -m http.server 8123`, then open `http://localhost:8123`.
- Rust crates live in `native/` (build with `native/mybrir/build.sh` or the per-crate `build.sh`).
- Read [AGENTS.md](AGENTS.md) for architecture rules and the required checks.

## Before you open a pull request

1. Keep the change small and focused on one thing.
2. Run the checks that apply to your change (see AGENTS.md "Validation").
3. Do not change `test_suite/` (read-only reference data) or `tests/equivalence-baseline.json`.
4. Describe what changed and how you tested it in the PR template.

## Style

- Match the surrounding code and naming.
- Keep comments short and useful.
- Check both light and dark themes for any visual change.

By contributing, you agree that your contribution is licensed under the project's [LICENSE](LICENSE).
