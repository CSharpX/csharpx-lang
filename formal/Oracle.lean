import ByteView
import FastSlice
import BurstGate
import DrainGate
import ScalarSpan
import Dictionary
import Collector
import Fifo
import RattleScalar
import TaskState

open CSharpX ByteView Fifo

-- Tab-separated input and expected observation. Only the input is sent
-- to the native executable. Each row must produce exactly one line.
private def emit (input : String) (expected : String) : IO Unit :=
  IO.println s!"{input}\t{expected}"

private def ranges : IO Unit := do
  let v : View := { owner := 1, data := 0, start := 1, count := 4 }
  let edges : List Int32 := [Int32.minValue, -1, 0, 1, 2, 3, 4, 5, Int32.maxValue]
  for s in edges do
    let ok := s.toUInt32 < v.count.toUInt32
    emit s!"index {s}" (if ok then toString (v.start + s + 1) else "bounds")
    let tail := slice v s (v.count - s)
    let first := if tail.count = 0 then 0 else tail.start + 1
    emit s!"tail {s}" (if fits v s tail.count then s!"{tail.count} {first}" else "range")
    for n in edges do
      let sub := slice v s n
      let first := if sub.count = 0 then 0 else sub.start + 1
      emit s!"slice {s} {n}" (if fits v s n then s!"{sub.count} {first}" else "range")

private def copies : IO Unit := do
  let v : View := { owner := 1, data := 0, start := 0, count := 6 }
  for src in [:7] do
    for dst in [:7] do
      for n in [:(7 - src)] do
        for space in [:(7 - dst)] do
          let fromView := slice v (Int32.ofNat src) (Int32.ofNat n)
          let toView := slice v (Int32.ofNat dst) (Int32.ofNat space)
          let (ok, after) := copyViews fromView toView (fun i => UInt8.ofNat (i + 1))
          let mut result : Nat := if ok then 1 else 0
          for i in [:6] do result := result * 10 + (after i).toNat
          emit s!"copy {src} {dst} {n} {space}" (toString result)

-- Every original element has a different repeated octet. Compare entire
-- words to detect incorrect strides, short moves, and wrong directions.
private def typedCopies (width : UInt64) : IO Unit := do
  let v : View := { owner := 2, data := 0, start := 0, count := 6 }
  let mem : Bytes := fun k => UInt8.ofNat (1 + k / width.toNat)
  for src in [:7] do
    for dst in [:7] do
      for n in [:(7 - src)] do
        for space in [:(7 - dst)] do
          let fromView := slice v (Int32.ofNat src) (Int32.ofNat n)
          let toView := slice v (Int32.ofNat dst) (Int32.ofNat space)
          -- Use the pre-copy snapshot specification proved by copy_spec.
          -- A functional directional loop would re-evaluate old states for
          -- every loaded lane, unlike the mutable native array.
          let ok := decide (fromView.count.toUInt32 ≤ toView.count.toUInt32)
          let after := if ok then
              snapshot (ScalarSpan.scaled fromView.start width)
                (ScalarSpan.scaled toView.start width)
                (ScalarSpan.scaled fromView.count width) mem
            else mem
          let mut result := toString ok.toNat
          for i in [:6] do
            let mut word := 0
            for k in [:width.toNat] do
              word := word * 256 + (after (i * width.toNat + k)).toNat
            result := result ++ " " ++ toString word
          emit s!"wordcopy {width} {src} {dst} {n} {space}" result

private def observe : Event Nat → String
  | .added _ => "added"
  | .taken x => s!"taken {x}"
  | .canceled => "canceled"
  | .notReady => "empty-or-full"
  | .disposed => "disposed"
  | .completed => "completed"
  | .closed => "closed"
  | .discarded _ => "discarded"
  | .parked => "parked"

private def queue (cap : Nat) (ops : List (Op Nat)) : IO Unit := do
  emit s!"new {cap}" "ready"
  let mut q : State Nat := {}
  for op in ops do
    let input := match op with
      | .offer x c => s!"add {x} {c.toNat}"
      | .take c => s!"take {c.toNat}"
      | .complete => "complete"
      | .dispose => "dispose"
      | .park => "park"
    let (event, next) := step cap q op
    q := next
    let properties := if q.disposed then "" else
      s!" {q.items.length} {q.closed.toNat} {(q.closed && q.items.isEmpty).toNat}"
    emit input (observe event ++ properties)

private def offers (start count : Nat) : List (Op Nat) :=
  (List.range count).map (fun i => .offer (start + i) false)

-- Enumerate all directed graphs on three objects, including self-loops,
-- and every root subset. The native harness uses three different layouts.
private def heaps : IO Unit := do
  for edges in [:512] do
    for mask in [:8] do
      let g : Collector.Heap := {
        objects := [2, 1, 0]
        roots := [0, 2, 0, 1].filter (fun i => mask.testBit i)
        children := fun i => [0, 1, 2].filter (fun j => edges.testBit (3 * i + j))
      }
      let live := (Collector.survivors g).foldl (fun a i => a + 2 ^ i) 0
      emit s!"heap {edges} {mask}" (toString live)

-- List lookup supplies the result independently of capacity, chain
-- layout, hashing, removed slots and the choice of key representation.
private def maps : IO Unit := do
  for capacity in ([4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 64] : List Nat) do
    let keys : List Int := [-2147483648] ++ (List.range 35).map (fun i => Int.ofNat (i * capacity))
    let mut entries := keys.zip (List.range' 1 36)
    for i in [:12] do
      let k : Int := Int.ofNat (3 * i * capacity)
      entries := entries.filter (fun e => e.1 != k)
      if i % 2 == 0 then entries := (k, 100+i) :: entries
    let probes : List Int := keys ++ [-1, 2147483647]
    for key in probes do
      let v := (Dictionary.lookup key entries).getD 0
      emit s!"map {capacity} {key}" s!"{v} {v} {entries.length} {entries.length}"

private def probes : IO Unit := do
  for count in [:25] do
    for start in [0, 3, 16] do
      for stop in [:(count+1)] do
        let found := if stop < count then toString stop else "-1"
        emit s!"probe {count} {start} {stop}" s!"{stop} {found}"

private def workers : IO Unit := do
  -- Bit i requests an exception in iteration i. A later successful
  -- iteration must see a cleared pending slot, even after suspension.
  for mask in [:32] do
    let mut result := 0
    for i in [:5] do
      result := result * 10 + (if mask.testBit i then 9 else i + 1)
    emit s!"tls {mask}" s!"{result} {result}"

private def gates : IO Unit := do
  for flags in [:16] do
    for samples in [Int32.minValue, 15, 16, 17, Int32.maxValue] do
      for warm in ([11, 12, 15, 16, 17] : List Int32) do
        for ready in ([2, 3, 4, 5, 6] : List Int32) do
          let input : BurstGate.Input := ⟨flags.testBit 0, flags.testBit 1, flags.testBit 2,
            flags.testBit 3, samples, warm, ready⟩
          emit s!"gate {flags} {samples} {warm} {ready}" (toString (BurstGate.admit input).toNat)
  let edges := [Int32.minValue, -1, Int32.maxValue]
  for flags in [:4] do
    for count in edges ++ (List.range 19).map Int32.ofNat do
      for fields in edges ++ (List.range 55).map Int32.ofNat do
        let wait := DrainGate.mayWait (flags.testBit 0) (flags.testBit 1) fields
        emit s!"drain {flags} {count} {fields}" s!"{DrainGate.take count fields} {wait.toNat}"

def main : IO Unit := do
  CSharpX.TaskState.emitCases
  ranges
  copies
  emit "worker" "ready"
  copies
  emit "join" "joined"
  typedCopies 4
  typedCopies 8
  maps
  probes
  workers
  gates
  let words : List Int32 := [Int32.minValue, -2147483647, -1073741824, -256, -2, -1, 0, 1,
    255, 1073741824, Int32.maxValue]
  for x in words do
    for y in words do
      emit s!"scalar {x} {y}" (RattleScalar.observe x.toUInt32 y.toUInt32)
  for cap in [1, 63, 64, 65, 129] do
    -- Reuse a partially drained block, wrap the ring, then cross block boundaries.
    queue cap ([.take false, .offer 0 true] ++ offers 1 64 ++ [.take true] ++
      List.replicate 41 (.take false) ++ offers 65 137 ++
      [.offer 202 true, .complete, .offer 203 false, .offer 204 true, .take true] ++
      List.replicate (cap + 1) (.take false) ++ [.complete, .dispose])
    -- Dispose a populated queue. Disposed status wins even over cancellation.
    queue cap (offers 1 cap ++ [.dispose, .take false, .offer 0 true, .take true, .complete])
  heaps
