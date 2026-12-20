import PauseBudget
import WorkerStart
import ThreadSlots
import ArrayCache
import ShortKey

open CSharpX

private def emit (input expected : String) : IO Unit :=
  IO.println s!"policy {input}\t{expected}"

-- Cover both clamps, odd division and the exact endpoints of the dead
-- band. Threshold samples straddle overflow without allocating a heap.
private def budgets : IO Unit := do
  let max := PauseBudget.maximum
  let half := max / 2
  let budgets : List UInt64 := [65536, 65537, 131071, 131072, 524287, 524288,
    524289, 1048575, 1048576]
  for budget in budgets do
    for target in [0, 1, 2, 5, 6, max - 1, max] do
      for pause in [0, 1, 2, 3, 5, 6, 7, half - 1, half, max - 1, max] do
        let newBudget := PauseBudget.tune budget pause target
        for live in [0, newBudget, half, half + 1, max] do
          let threshold := PauseBudget.threshold live newBudget
          emit s!"budget {budget} {pause} {target} {live}" s!"{newBudget} {threshold}"

private def reservations : IO Unit := do
  for limit in [1:9] do
    for count in [1:limit+1] do
      for starting in [:limit-count+1] do
        for demand in [:limit+2] do
          let ok := WorkerStart.expand (Int32.ofNat count) (Int32.ofNat starting)
            (Int32.ofNat limit) (Int32.ofNat demand)
          emit s!"start {count} {starting} {limit} {demand}" (toString ok.toNat)

private def cache : IO Unit := do
  let max := PauseBudget.maximum
  for n in (List.range 1041).map UInt64.ofNat ++ [max] do
    for (r, l) in [(0, 1024), (1023, 1024), (129, 128), (max - 136, max), (max, max)] do
      let ok := ArrayCache.fits n r l
      emit s!"cache {n} {r} {l}" s!"{ArrayCache.slot n} {ok.toNat}"
  for budget in ([65536, 65537, 131072, 524288, 1048576] : List UInt64) do
    for limit in [0, 1, 65535, 65536, 65537, 131072, 524287, 1048576, max] do
      for target in [0, 1, max] do
        emit s!"cap {budget} {limit} {target}" (toString (ArrayCache.cap budget limit target))

-- The mismatch position equal to the length leaves both keys equal.
-- Derive expected equality by a byte scan, independent of the two loads.
private def keys : IO Unit := do
  for n in [8:17] do
    for pos in [:n+1] do
      for pad in [:8] do
        let a : ShortKey.Bytes := fun i => UInt8.ofNat (73*i + 13)
        let b : ShortKey.Bytes := fun i => if i = pos then a i ^^^ 128 else a i
        let same := (List.range n).all (fun i => a i == b i)
        let read := fun bytes => s!"{ShortKey.word bytes 0} {ShortKey.word bytes (n-8)}"
        emit s!"key {n} {pos} {pad}" s!"{same.toNat} {read a} {read b}"

-- Interleave two saved task heaps on one thread. Each saved heap
-- carries a different GC budget, due flag and pending exception.
private def transfers : IO Unit := do
  let budgets : List UInt64 := [65536, 131072, 524288, 1048576]
  for a in budgets do
    for b in budgets do
      for x in [:4] do
        for y in [:4] do
          let mut s : ThreadSlots.State := { worker := 0, cells := fun _ => {} }
          let mut expected := ""
          for flag in [x, y, x] do
            let c : ThreadSlots.Cells := ⟨flag.testBit 0, (flag / 2)⟩
            s := ThreadSlots.next s (.write c)
            let active := s.cells s.worker
            expected := expected ++ s!" {active.due.toNat} {active.pending}"
          emit s!"slots {a} {b} {x} {y}" s!"{a} {b} {a}{expected}"

def main : IO Unit := do
  budgets
  reservations
  transfers
  cache
  keys
