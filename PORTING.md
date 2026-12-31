# Porting record — 0.3.1: Rust → D (LDC)

Version 0.3.1 is a behavior-preserving rewrite of perennis 0.2.1 (Rust) in the
D programming language, built with LDC. No features were added or removed.

## What changed

- All 15 Rust modules were mapped 1:1 to D modules under `source/`. Three
  support modules were added: `sqlite.d` (thin wrapper over the `etc.c.sqlite3`
  bindings shipped with Phobos, linked against the system `libsqlite3.so.0`),
  `tomlmini.d` (a small TOML reader covering the configuration schema), and
  `jsonwriter.d` (a deterministic JSON writer matching serde_json output).
- UI assets and the SATA interpretation table are embedded in the binary at
  compile time (D `import()`), as they were with Rust `include_str!`. The SATA
  table moved from `data/sata_models.toml` to `assets/sata_models.toml`.
- The database schema (12 tables), configuration format, control-socket
  protocol, WebUI and CLI output are unchanged. A 0.2.x database is opened
  as-is; no migration is performed or needed.

## Verification

- All 33 Rust unit tests were ported to D `unittest` blocks; with the
  regression tests added during review, the suite stands at 36 tests, all
  passing.
- Scratch databases created by each implementation were read by the other;
  schema definitions matched exactly, and CLI output (20 cases) and HTTP
  responses (108 cases, screens, assets and APIs) matched byte for byte in
  Japanese and English.
- The same comparison was repeated against a backup copy of a production
  database: every endpoint matched byte for byte in both languages.
- An independent post-implementation review found one real defect (a stale
  `unit_bytes` written when a baseline is re-adopted after a rollback with a
  changed calibration unit), a latent ordering hazard in the SATA table scan,
  an exponential-notation difference in the CLI `drives` wear display for
  extreme values, and a worker-thread robustness difference on `accept()`
  errors. All four were fixed with regression tests. Remaining known
  differences, judged harmless in the supported configuration surface, are
  recorded in the project notes: the TOML reader accepts a subset of general
  TOML (arrays spanning lines with comments, date/time literals, array tables
  are rejected; a few non-conformant forms are accepted), arithmetic in a few
  reconciliation paths wraps instead of saturating (only reachable with
  corrupted, extreme database values), and exact error message wording for
  malformed TOML/JSON and OS failures can differ.

## Numbers (same host, loopback)

| Metric | D 0.3.1 | Rust 0.2.1 |
|---|---:|---:|
| `/api/drives` latency (median of 20) | 1.702 ms | 1.335 ms |
| Collector RSS | 8,496 KiB | 5,588 KiB |
| Server RSS | 12,236 KiB | 7,904 KiB |
| Release binary | 2,348,328 B | 3,947,280 B |
