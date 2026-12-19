# Task publication in Rattle’s word machine

[`RattleWords.lean`](RattleWords.lean) proves a one-shot producer and
consumer handoff. The example models the order of operations in
[`runtime/tasks.c`](../runtime/tasks.c). A worker stores `job->result`
in `run_task`, then `publish_ready` sets `job->ready` with a release store.
The owner checks readiness with an acquire load in `task_ready` and
`join_task` waits before copying the result.

## The result

Start with separate result and ready cells, a zero ready flag, empty
buffers and two distinct agents. Other agents are idle. The writer
stores an arbitrary value, then sets ready to one. The reader observes
ready equal to one and then reads the result.

`task_publication` proves that **every completed run of this protocol
returns the written value** and leaves that value and the set flag in
memory. The proof tracks buffered and unissued stores together. Issuing
a store preserves their combined order. Removing the oldest store can
make the flag visible only after the result has reached memory.
`task_publication_possible` constructs a legal run for every payload
and initial memory, using `Run.drain` to flush both writes.

`early_flag_exposes_stale` reverses the producer’s stores. The proof
constructs a run where both writes have been issued but only the ready
flag has reached memory. The reader sees one and gets the old result.
This works whenever the new result differs from the old one.

`forward_latest` and `peer_after_drain` use `flush_lookup` and
`lookup_none` to prove which value a local or remote reader sees.
`Run.fenced` constructs a run that drains a writer’s queue before its
fence. The one-shot handoff itself needs only FIFO store order.

The model assumes indivisible words and ordered accesses. It covers
finite runs in which the reader sees the set flag. It gives no progress
guarantee and does not establish C11 or LLVM lowering, hardware behavior,
GC ownership, job lifetime, reuse or competing writers.

## Source and replay

This Apache-2.0 adaptation of Anthropic’s Rattle uses revision
`3237c1496bb7566637d2bacf51c67d8c984d4e56`. The agent type comes from
[`Machine/Memory.lean`](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86/Machine/Memory.lean#L19-L22).
The word machine and six original proofs come from
[`Proofs/Words.lean`](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86/Proofs/Words.lean#L13-L76).
The standalone port replaces imports and the namespace and omits
the event translation and full x86 TSO correspondence. See the
[license](third_party/rattle/LICENSE) and [notice](third_party/rattle/NOTICE).

Run this from the repository root with Lean 4.24.0. The proof needs
only Lean’s standard library.

```sh
lean -DwarningAsError=true formal/RattleWords.lean
```
