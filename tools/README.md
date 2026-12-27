# CSharpX Tools

Automation scripts for SDK packaging, release staging, formal proof checking, runtime sanitizer harnesses, and end-to-end service verification. Run Python scripts with `python3 -B` from the repository root to avoid creating `__pycache__/` directories.

## SDK, installers & release pipeline

- `package_sdk.py` — Build (optional `--build` / `--target`) and assemble host SDK ZIPs with license notices and packaged docs.
- `package_managers.py` — Validate installer pins and generate Homebrew formula (`csharpx.rb`) and WinGet manifests.
- `package_pypi.py` — Assemble PEP 427 binary wheels and source distributions bundling `csxx`.
- `prepare_release.py` — Verify all four host SDKs, VSIX, routing package, installers, and manifests, then write `SHA256SUMS`.
- `verify_ci.py` — [Review a CI run](../docs/release-rehearsal.md#check-the-ci-downloads) using GitHub CLI. Download artifacts with digest checks and recompute the recorded decision against the matching clean revision.
- `rc_metadata.py` and `replay_rc.py` — [Rehearse the RC](../docs/release-rehearsal.md#rehearse-the-rc) with a version-only commit and replay the two reviewed CI previews on a native host.
- `measure_release.py` — Run the five [website workloads](../site/README.md#performance-inputs) on Apple Silicon with a reviewed SDK and package the measured JSON files for the site.
- `fetch_baseline.py` and `verify_upgrade.py` — Fetch the pinned prior release and replay its sources, cache, CLI, C ABI, editor and database recovery.
- `verify_bundles.py` — Read previous and current SDK source bundles in Debug and Release. Check project symbols on first use, on repeat and with caching disabled.
- `qualify_sdk.py` — Run the host SDK on task, service, database and HTTP workloads. Validate raw reports with `release_evidence.py`.
- `rehearse_install.py` — Install, upgrade, revert and remove both SDKs and wheels in isolation. Use `--code code` for the VSIX cycle.
- `verify_publisher.py` — Verify an authenticated release manifest, then optionally compare live downloads and the tap.
- `first_use.py` — Generate an empty private worksheet for five participants.
- `check_release.py` — Recalculate the [release decision](../docs/release-rehearsal.md) from evidence tied to specific SDKs. Promotion also requires a clean Git checkout and matching clean revisions in all native reports. Source archives and local edits can still be used to rehearse individual checks. `test_release.py` checks the tools with offline fixtures.
- `site_release.py` — Verify GitHub Release, CI, and benchmark provenance metadata for `site/build.py`.
- `verify_sdk.py` — Smoke-test an extracted SDK archive end-to-end (examples, docs links, proofs, incremental builds, and packages).
- `verify_install.py` — Exercise clean installation, upgrade, and removal paths for `install.sh` / `install.ps1`.
- `verify_packages.py` — Verify generated Homebrew formulas, WinGet manifests, and package archive invariants.
- `verify_staging.ps1` — Windows PowerShell staging verification script for release assets.

## Language compatibility & formal proofs

- `verify_compat.py` — Differential test runner comparing CSharpX (`Debug` and `Release`) against an isolated .NET 10 Roslyn SDK across `tests/compatibility/`.
- `check_formal.py` — Replay Lean 4.24.0 proof models and C/CSharpX oracle checks under `formal/`.

## Runtime, task & deadline harnesses

- `verify_tasks.py` — Compile and execute the native task/GC runtime harness with optional `--sanitize address` or `--sanitize thread`.
- `verify_deadlines.py` — Verify monotonic timer/deadline ordering and negative checks for `Stopwatch`.
- `verify_lifecycle.py` — Test service startup, health checks, signal handling, and graceful shutdown.
- `verify_soak.py` — Run sustained multi-worker runtime soak checks under normal and stress GC settings.
- `verify_apps.py` — Launch packaged example applications against loopback receivers to validate end-to-end CLI behavior.

## HTTP, TLS, JWT, SQLite & PostgreSQL verifiers

- `verify_capacity_api.py` — Test `CapacityApi` buffer budgets, overload shedding, and recovery.
- `verify_concurrent_api.py` — Test `ConcurrentApi` concurrent request handling and event channels.
- `verify_connections.py` — Exercise persistent HTTP/1.1 Keep-Alive connection reuse and closure semantics.
- `verify_https.py` — Verify OpenSSL 3 HTTPS listener startup, TLS handshakes, and certificate rotation.
- `verify_jwt.py` — Check HMAC/RSA JWT verification, expiry, and scoped permission enforcement.
- `verify_inventory_api.py` — Verify `InventoryApi` idempotent stock reservations and contention handling.
- `verify_store_api.py` — Verify `StoreApi` concurrent SQLite WAL CRUD, conflict responses, and client recovery.
- `verify_backend_rollback.py` — Test database rollback and crash recovery integrity across backend APIs.
- `with_postgres.py` — Helper managing a disposable local PostgreSQL cluster for isolated verification runs.
- `verify_postgres.py` — Exercise native `libpq` PostgreSQL queries, transactions, pooling, and cancellation.
- `verify_orders_api.py` — End-to-end `OrdersApi` test against an isolated PostgreSQL cluster and OpenSSL 3 TLS.
- `verify_orders_service.py` — Operator-level `OrdersApi` verification covering metrics, drain, and read-only ingress.
- `verify_public_orders.py` — Check deployed/public read-only `OrdersApi` ingress endpoints.
- `test_public_orders.py` — Unit tests for `verify_public_orders.py`.
