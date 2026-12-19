import Std

-- Independent scalar specification, with neither masks nor vector loads.
private def emit (lo hi offset : Nat) (bs : List Nat) : IO Unit := do
  let input := String.intercalate " " (["range", toString lo, toString hi,
    toString offset, toString bs.length] ++ bs.map toString)
  let pos := bs.findIdx (fun b => if lo ≤ hi then lo ≤ b && b ≤ hi else lo ≤ b || b ≤ hi)
  let output := if pos == bs.length then "-1" else toString pos
  IO.println s!"{input}\t{output}"

def main : IO Unit := do
  -- Every byte in every lane, including values on both sides of 127.
  for lane in [:16] do
    for b in [:256] do
      emit 96 200 (lane + 1) ((List.replicate 16 251).set lane b)
  -- One match at every offset, then a miss. Cover each partial vector
  -- length, reversed ranges, high bytes, equal bounds and multiple hits.
  for n in [:81] do
    for i in [:(n + 1)] do
      emit 0 31 9 ((List.replicate n 32).set i 9)
    for (lo, hi) in [(255, 0), (192, 32), (1, 0), (0, 255), (0, 0), (255, 255), (128, 129), (9, 9)] do
      emit lo hi 3 ((List.range n).map fun i => [248, 128, 9, 255, 129, 0][i % 6]!)
