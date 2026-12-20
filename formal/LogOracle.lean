import LogRanges

open CSharpX.LogRanges

-- A serial oracle independent of file partitions. Rows cycle through
-- 18 route IDs. Each valid row contributes 11 bytes and 5 microseconds.
private def expected (n a b : Nat) : String := Id.run do
  let input := List.range n
  let errors := input.map (fun i => i+1 == a || i+1 == b)
  let first := errors.findIdx id
  if first < n then return s!"Line {first+1}: expected digits in field 2"
  let mut output := "ok"
  for key in [:18] do
    let count := (input.filter fun i => i % 18 == key).length
    if count > 0 then
      output := output ++ s!" {key}/{count}/0/0/{count*11}/{count*5}/5"
  return output

def main : IO Unit := do
  -- n, malformed row numbers (one-based, zero means none), terminator
  -- mode (LF, CRLF, final row without LF), route zero spans 4 KiB.
  let cases : List (Nat × Nat × Nat × Nat × Nat) := [
    (0,0,0,0,0), (1,0,0,2,0), (3,0,0,1,0), (65,0,0,0,0), (131,0,0,1,0),
    (39,0,0,2,1), (1,1,0,2,0), (131,1,130,1,0), (131,107,33,0,0),
    (131,131,0,2,0), (39,25,9,0,1), (65,49,48,2,0)]
  for (n, a, b, mode, wide) in cases do
    for size in [1,17,4096] do
      IO.println s!"log {n} {a} {b} {mode} {wide} {size}\t{expected n a b}"
