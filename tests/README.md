# CSharpX Test Suite

Integration tests for `csxx` live directly in this directory as 102 Cargo test targets (`.rs`), alongside the Roslyn differential corpus (`compatibility/`) and native C/C++ interop fixtures (`native/`). Run the full suite with `cargo test --locked`, or run a single suite with `cargo test --locked --test <name>`.

## Layout

- `compatibility/` — 337-case differential suite comparing CSharpX (`Debug` and `Release`) against Microsoft Roslyn across `match/`, `reject/`, and `unsupported/` (`cases.json`, [compatibility/README.md](compatibility/README.md)). Run via `python3 -B tools/verify_compat.py`.
- `native/` — 34 C source and header fixtures used by FFI, ABI, runtime, and sanitizer tests.

## Integration test suites (102 `.rs` targets)

### Parser, semantics, generics & C# 14 subset
`choices.rs`, `csharp_subset_expansion.rs`, `csharp_veteran_semantics.rs`, `definite.rs`, `enums.rs`, `functional.rs`, `generic_records.rs`, `generic_structs.rs`, `generics.rs`, `inference.rs`, `integers.rs`, `interpolation.rs`, `language.rs`, `linq_collections.rs`, `linq_fusion.rs`, `linq_semantics.rs`, `linq_values.rs`, `namespaces.rs`, `numeric_edges.rs`, `objects.rs`, `overloads.rs`, `phase1_systems.rs`, `phase3_async_generators.rs`, `pillar2_production.rs`, `record_equality.rs`, `record_members.rs`, `record_storage.rs`, `record_structs.rs`, `runtime_text.rs`, `stock_ledger.rs`, `text.rs`, `values.rs`, `when_binding.rs`.

### Spans, memory profiles, SIMD, bounds & codegen
`binary34.rs`, `bounds31.rs`, `byte_memory.rs`, `byte_views.rs`, `bytes.rs`, `codegen32.rs`, `codegen33.rs`, `log_blocks.rs`, `memory.rs`, `memory_profiles.rs`, `phase2_baremetal_simd.rs`, `pointers.rs`, `span31.rs`, `split_views.rs`, `utf831.rs`, `vector32.rs`, `writable_views.rs`.

### Tasks, channels, GC & exceptions
`async_disposal.rs`, `cancellation.rs`, `channels.rs`, `collection_gc.rs`, `collections.rs`, `concurrent_queue.rs`, `continuations.rs`, `exception_gc.rs`, `file_async.rs`, `flush_probe.rs`, `gc_profile.rs`, `io.rs`, `leased_io.rs`, `object_gc.rs`, `runtime_faults.rs`, `stack_trace.rs`, `streams.rs`, `task_capacity.rs`, `tasks.rs`, `worker_closures.rs`.

### OS systems, C FFI 2.0, COM & cross-target AOT
`bcl_expansion.rs`, `com_interop.rs`, `cross_target.rs`, `ffi2.rs`, `native_abi.rs`, `os_systems.rs`.

### HTTP, Web 2.0, JSON, SQLite & PostgreSQL
`arrival_audit.rs`, `http.rs`, `http_large_streaming.rs`, `json.rs`, `json_integer.rs`, `json_records.rs`, `json_try_numbers.rs`, `listener.rs`, `listener_backpressure.rs`, `listener_profile.rs`, `nested_json.rs`, `postgres.rs`, `routing.rs`, `sqlite.rs`, `store_writer.rs`, `taskbook.rs`, `web_server2.rs`.

### CLI, packages, caching, fuzzing, debug & formal proofs
`cli.rs`, `compiler_stack.rs`, `debug.rs`, `frontend_cache.rs`, `native_cache.rs`, `packages.rs`, `packages_lock.rs`, `phase4_toolchain_proofs.rs`, `proof.rs`.
