# StoreApi commit and reply ordering

[`CommitBatch.lean`](CommitBatch.lean) uses the labelled transition
system and reachability proofs from Anthropic's Rattle. The model follows
the single writer in [`Notes.ProcessAsync`](../examples/StoreApi/Notes.csxx).
The main result, `trace_reply`, applies to **any occurrence of a reply in
any finite run**. Its ordinal equals the number of earlier replies. If its
signed 64-bit result is positive, the earlier events contain a confirmed
commit of that exact request and result.

An ordinal counts complete commands removed from the FIFO. It is distinct
from a returned database row ID. For example, two successful updates can
both return `1` but have different ordinals. The model keeps an append-only
history of writes for the proof. A later update or deletion can still change
the actual database.

## Relation to the writer

| Model event | Writer behavior |
| --- | --- |
| `stage` | Consume one command triple. Store its signed result in the current batch, which has room for at most 16 commands. A positive result represents a successful change. A missing note, conflict or failed savepoint contributes no write. |
| `resolve commit` | A confirmed COMMIT records positive changes and prepares every original result for publication. |
| `resolve rollback` | The transaction aborts. No change persists and every reply becomes `-2`. |
| `resolve (ambiguous persisted)` | SQLite reports failure. The writes may or may not have persisted. Both choices prepare only `-2` replies. |
| `reply` | A single successful `TryWrite` removes the first prepared result. This transition does not check the commit history. |
| `interrupt` | The writer stops with an arbitrary suffix still outstanding. The frozen state records where it stopped. |

`publish_spec` models the complete truth table of
`Receipt.Publish(bool committed, long result)`. `failure_mask` lifts it to
a whole batch. The proof computes the map when a decision is recorded.
The writer computes it lazily at each send, with the same fixed decision
and unchanged result slots until all sends finish. On failure a slot may
still hold a value from the previous group. Every such value maps to
`-2`, independent of whether that slot was overwritten.

## Proof structure

The file directly imports [Rattle's reachability module](third_party/rattle/X86/Proofs/Reachable.lean)
and uses its [`X86.Lts` definitions](third_party/rattle/X86/Base/Lts.lean).
Both are distributed under the [upstream license](third_party/rattle/LICENSE)
with its [notice](third_party/rattle/NOTICE).

- `preserve` and `always_valid` prove the invariant by induction. Sent,
  ready and staged ordinals together form exactly the consecutive range
  from zero to the next command. Every positive sent or ready item occurs
  in the store history with a confirmed decision.
- `Steps.reaches` applies that invariant to finite runs. `batch_bound`
  and `decided_size` bound the outstanding slots and show that a decision
  prepares exactly one result per command in a nonempty batch of at most 16.
- `history` reconstructs the sent and persisted records from event labels.
  `Reachable.steps` supplies such a finite history for every reachable state.
  `reply_after_commit` uses only the prefix before a send. `trace_reply`
  splits a run there, so a later commit cannot justify an earlier reply.
- `Steps.snoc` builds `recovery_trace`. The first write persists but its
  commit is ambiguous. It receives `-2`. A later batch commits, replies
  positively and stops. `early_publish_invalid` shows how a hypothetical
  direct send from the staged results would violate the invariant.

## Scope

The model assumes a single consumer of complete commands, a FIFO reply
channel and a positive result only for a successful change in the transaction.
It assumes a successful COMMIT persists the group's successful changes.
A failed transaction can resolve without confirming any write, including
when its durable outcome is unknown. A later batch starts after the
previous results have drained. Interruptions can occur between any events.
A run that stops during a commit can include the ambiguous decision before
interruption. No progress or reply delivery is promised after interruption.

The proof does not derive these events from compiled code or verify SQLite,
WAL synchronization, power-loss behavior, channel scheduling, network
delivery, client retries or exactly-once execution. Checking the scalar
helper separately covers its return expression. The async writer still
needs native integration and fault-injection tests.
