# Automatic checkpoint interval experiment

Stage a separate copy of StoreApi. On a 4096-byte page database and
a writer with the normal 1000-frame automatic checkpoint interval, the
experiment requests 4096 frames on that connection and verifies the
result. It reapplies the rule after reopening. Other settings keep the
original interval. A longer interval may reduce the frequency of database
syncs during commit but increase the cost per checkpoint and the amount
of uncheckpointed data. An active reader can prevent checkpoint progress
at either interval. Neither value caps the WAL file size.

```sh
python3 -B benchmarks/store-arrivals/checkpoint-window/test_stage.py --compiler target/release/csxx
python3 -B benchmarks/store-arrivals/checkpoint-window/stage.py target/checkpoint-trial
```

The test opens pre-existing databases at 4096 and 8192 bytes per page.
It checks the interval and FULL or EXTRA on the writer before each
transaction, including recovery from failed transactions, then checks
database integrity from a new connection. Those per-transaction checks
are test instrumentation and stay out of timed runs.

For a paired trial use independent copies of the same revision's
`benchmarks` and `tools` under both source roots. Use the same release
compiler, database directory on the target volume and four workers.
Follow the [fixed-rate protocol](../../../docs/windows-store-0291.md)
with the staged copy as B. Keep the app's 16-write limit, commit-before-
reply ordering, wait policy and synchronization level unchanged. Run
`store_writer_probe.py --trace-storage` separately from uninstrumented
comparisons. Compare database syncs, WAL syncs and their durations separately.

For the mixed comparison run the staged `benchmarks/store_compare.py`
against the original root at 8 and 32 clients with SQL timing retained.
Replay both reports with the staged `benchmarks/store_crud_gate.py`
and `benchmarks/store_commit_overlap.py`. Each accepts the same two
report paths, baseline root and compiler. The overlap tool additionally
requires `--output PATH`. Include the fixed-rate, mixed, recovery and
resource outcomes before considering a policy change.
