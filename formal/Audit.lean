import Lean
import LogRanges
import ArrayCache
import DrainGate
import ShortKey
import PauseBudget
import WorkerStart
import FastSlice
import ThreadSlots
import BurstGate
import ByteView
import ScalarSpan
import ByteRange
import Dictionary
import PackedPrefix
import Decimal
import Packed
import Collector
import Contracts
import Fifo
import CommitBatch
import RattleScalar
import RattleWords
import TaskHeap
import TaskState
import NativeTransfer
import Program
import Elf
import X86.Proofs.Reachable

open Lean CSharpX

-- Name every required result so that deleting a proof cannot turn a
-- regression into a smaller, passing suite. Check transitive dependencies,
-- including definitions and auxiliary lemmas introduced by tactics.
run_cmd do
  let results := [
    ``NativeTransfer.conserve_step, ``NativeTransfer.conserve,
    ``NativeTransfer.at_most_once, ``NativeTransfer.claim_disarms_collector,
    ``NativeTransfer.single_receiver,
    ``NativeTransfer.delivered_keeps_ownership, ``NativeTransfer.cleanup_exact,
    ``X86.Lts.Reachable.trans, ``X86.Lts.Reachable.head, ``X86.Lts.Steps.snoc,
    ``X86.Lts.Steps.reaches, ``X86.Lts.Reachable.steps,
    ``PauseBudget.tune_exact, ``PauseBudget.tune_valid, ``PauseBudget.direction,
    ``PauseBudget.history, ``PauseBudget.threshold_exact, ``PauseBudget.threshold_progress,
    ``WorkerStart.expand_exact, ``WorkerStart.preserve, ``WorkerStart.always_valid,
    ``WorkerStart.stop_safe, ``WorkerStart.stale_snapshots,
    ``ByteView.unsigned_start, ``ByteView.remaining, ``ByteView.guard_exact,
    ``ByteView.fast_slice,
    ``ThreadSlots.exclude_chain, ``ThreadSlots.no_async_caller, ``ThreadSlots.exclusion_closed,
    ``ThreadSlots.region_exact, ``ThreadSlots.address_stable, ``ThreadSlots.reload_current,
    ``ThreadSlots.resumed_cells, ``ThreadSlots.stale_reads,
    ``BurstGate.admit_exact, ``BurstGate.delay_exact, ``BurstGate.erase_waits,
    ``BurstGate.reply_after_commit,
    ``LogRanges.seek_first, ``LogRanges.nominal_bounds, ``LogRanges.cut_first,
    ``LogRanges.monotone, ``LogRanges.unique, ``LogRanges.coverage, ``LogRanges.reuse_prefix,
    ``LogRanges.carry_exact, ``LogRanges.claimed_prefix, ``LogRanges.exclusive,
    ``LogRanges.total_add, ``LogRanges.one_hot, ``LogRanges.joined, ``LogRanges.earlier_valid,
    ``LogRanges.serial_failure, ``LogRanges.earliest_error, ``LogRanges.minimum,
    ``LogRanges.reported_line, ``LogRanges.local_count_is_insufficient,
    ``ArrayCache.class_exact, ``ArrayCache.same_class, ``ArrayCache.fits_exact,
    ``ArrayCache.credit_roundtrip, ``ArrayCache.cap_exact, ``ArrayCache.tuned_valid,
    ``ArrayCache.refund_exact, ``ArrayCache.credits_balanced, ``ArrayCache.trim,
    ``DrainGate.wait_exact, ``DrainGate.take_exact, ``DrainGate.capacity,
    ``DrainGate.triple_available, ``DrainGate.same_commands, ``DrainGate.failed_batch,
    ``ShortKey.pack_bound, ``ShortKey.pack_exact, ``ShortKey.word_exact, ``ShortKey.coverage,
    ``ShortKey.match_exact, ``ShortKey.loads_in_range, ``ShortKey.xor_exact,
    ``ShortKey.cache_exact, ``ShortKey.length_required, ``ShortKey.gap,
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
    ``ScalarSpan.scaled_exact, ``ScalarSpan.scaled_range, ``ScalarSpan.element_address,
    ``ScalarSpan.copy_spec, ``ScalarSpan.loop_guard, ``ScalarSpan.loop_elision,
    ``ScalarSpan.descriptor_guard, ``ScalarSpan.fast_path, ``ScalarSpan.span_loop,
    ``ScalarSpan.reverse_slot, ``ScalarSpan.unstable_counterexamples,
    ``ScalarSpan.predecessor, ``ScalarSpan.inclusive_iff, ``ScalarSpan.descending_prefix,
    ``ScalarSpan.descending_guard,
    ``ByteRange.lane_iff, ``ByteRange.first_spec, ``ByteRange.split_first, ``ByteRange.mask_bound,
    ``ByteRange.mask_zero, ``ByteRange.trailing_exact, ``ByteRange.half_exact,
    ``ByteRange.block_exact, ``ByteRange.tail_exact, ``ByteRange.scan_exact, ``ByteRange.index_spec,
    ``ByteRange.vector_safe, ``ByteRange.tail_safe, ``ByteRange.common_guard,
    ``ByteRange.common_full, ``ByteRange.common_skip,
    ``Dictionary.power_guard, ``Dictionary.bucket_exact, ``Dictionary.hash31,
    ``Dictionary.cache_hit, ``Dictionary.cache_history, ``Dictionary.find_exact,
    ``Packed.trailing_dvd, ``Packed.leading_digits, ``Packed.count_full, ``Packed.count_exact,
    ``Packed.pad_input, ``Packed.pad_bytes, ``Packed.shift_safe, ``Packed.packed_prefix,
    ``Decimal.ascii_iff, ``Decimal.digit_iff, ``Decimal.digit_exact,
    ``Decimal.monotone, ``Decimal.digits_bound, ``Decimal.nine_digits,
    ``Decimal.accumulate_exact, ``Decimal.scan_eq_copy, ``Decimal.prefix_valid,
    ``Decimal.scan_exact, ``Decimal.outside_irrelevant, ``Decimal.final_limit,
    ``Decimal.signed_result,
    ``Packed.test_lanes, ``Packed.accepts_iff, ``Packed.choose_exact,
    ``Packed.decode_pairs, ``Packed.make_pairs, ``Packed.pick_pairs,
    ``Packed.decode_exact, ``Packed.octets_valid, ``Packed.reassemble,
    ``Packed.packed_correct, ``Packed.packed_continuation,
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
