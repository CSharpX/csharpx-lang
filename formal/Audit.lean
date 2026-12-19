import Lean
import ByteView
import Collector
import Contracts
import Fifo
import CommitBatch
import RattleScalar
import RattleWords
import TaskHeap
import TaskState
import Program
import Elf
import X86.Proofs.Reachable

open Lean CSharpX

-- Name every required result so that deleting a proof cannot turn a
-- regression into a smaller, passing suite. Check transitive dependencies,
-- including definitions and auxiliary lemmas introduced by tactics.
run_cmd do
  let results := [
    ``X86.Lts.Reachable.trans, ``X86.Lts.Reachable.head, ``X86.Lts.Steps.snoc,
    ``X86.Lts.Steps.reaches, ``X86.Lts.Reachable.steps,
    ``Closed.call_contracts, ``Closed.run_entry,
    ``Closed.Elf.header_length, ``Closed.Elf.load_elf, ``Closed.Elf.independent,
    ``Closed.Elf.sound, ``Closed.Elf.exit_status,
    ``TaskHeap.output_roots, ``TaskHeap.rescan, ``TaskHeap.preserve,
    ``TaskHeap.always_shape, ``TaskHeap.exclusive, ``TaskHeap.adopted_exact,
    ``TaskHeap.wait_safe, ``TaskHeap.suspend_restore, ``TaskHeap.private_collection,
    ``TaskHeap.ready_exact, ``TaskHeap.passive_adoption, ``TaskHeap.hold_after_wait,
    ``TaskHeap.release_last, ``TaskHeap.abandoned, ``TaskHeap.root_only_loses_child,
    ``TaskState.step_valid, ``TaskState.always_valid, ``TaskState.replay_iff,
    ``TaskState.reachable_iff, ``TaskState.at_most_once, ``TaskState.no_lost_wakeup,
    ``TaskState.dispatch_once, ``TaskState.stable_after_resume, ``TaskState.cancel_idempotent,
    ``TaskState.registration_race, ``TaskState.cancellation_race, ``TaskState.lost_without_recheck,
    ``CommitBatch.publish_spec, ``CommitBatch.failure_mask, ``CommitBatch.prepared_sound,
    ``CommitBatch.preserve, ``CommitBatch.always_valid, ``CommitBatch.batch_bound,
    ``CommitBatch.interrupted, ``CommitBatch.history, ``CommitBatch.reachable_history,
    ``CommitBatch.reply_ordinal, ``CommitBatch.reply_after_commit, ``CommitBatch.decided_size,
    ``CommitBatch.trace_reply, ``CommitBatch.recovery_trace, ``CommitBatch.early_publish_invalid,
    ``RattleWords.early_flag_exposes_stale,
    ``RattleWords.upd_self, ``RattleWords.upd_upd, ``RattleWords.upd_cons,
    ``RattleWords.Run.drain, ``RattleWords.flush_lookup, ``RattleWords.lookup_none,
    ``RattleWords.forward_latest, ``RattleWords.peer_after_drain, ``RattleWords.Run.fenced,
    ``RattleWords.task_publication, ``RattleWords.task_publication_possible,
    ``RattleScalar.add_carry, ``RattleScalar.add_overflow, ``RattleScalar.sub_borrow,
    ``RattleScalar.sub_overflow, ``RattleScalar.comparisons, ``RattleScalar.add_widened,
    ``RattleScalar.sub_widened,
    ``ByteView.fits_iff, ``ByteView.slice_safe, ``ByteView.unsigned_index,
    ``ByteView.index_safe, ``ByteView.copy_fits, ``ByteView.copy_addresses,
    ``ByteView.forward_exact, ``ByteView.backward_exact, ``ByteView.move_exact,
    ``ByteView.view_copy_spec,
    ``Collector.reachable_in_heap, ``Collector.mark_budget, ``Collector.mark_update,
    ``Collector.visit_update, ``Collector.roots_ok, ``Collector.scan_ok,
    ``Collector.drain_ok, ``Collector.trace_exact, ``Collector.sweep_exact,
    ``Collector.retained_valid, ``Collector.sweep_idempotent, ``Collector.no_roots,
    ``Contracts.sequence, ``Contracts.branch, ``Contracts.order_exact,
    ``Contracts.ordinal_bound, ``Contracts.classify_head, ``Contracts.deterministic,
    ``Contracts.step_safe, ``Contracts.prefix_safe, ``Contracts.terminate_from_head,
    ``Contracts.complete_prefix, ``Contracts.total_correct, ``Contracts.count_step,
    ``Contracts.count_conditions, ``Contracts.count_progress, ``Contracts.count_returns_bound,
    ``Fifo.step_valid, ``Fifo.trace_valid, ``Fifo.step_fifo, ``Fifo.trace_fifo,
    ``Fifo.step_closed, ``Fifo.no_add_after_complete, ``Fifo.cancellation_keeps_items,
    ``Fifo.drain_after_complete, ``Fifo.dispose_terminal, ``Fifo.slot_safe,
    ``Fifo.slot_distinct, ``Fifo.block_append, ``Fifo.block_take
  ]
  let allowed := [``propext, ``Classical.choice, ``Quot.sound]
  unless results.eraseDups.length == results.length do
    throwError "duplicate theorem in the required audit list"
  for name in results do
    let .thmInfo _ ← getConstInfo name | throwError "{name} must be a theorem"
    for dep in ← collectAxioms name do
      unless allowed.contains dep do
        throwError "{name} depends on forbidden axiom {dep}"
  IO.println s!"Audited {results.length} theorems"
