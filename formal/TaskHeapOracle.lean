import TaskHeap

open CSharpX.TaskHeap

private def mask (ids : List Nat) : Nat :=
  ids.foldl (fun a i => a + 2 ^ i) 0

-- Snapshot the projected child and owner object sets, then the handle,
-- cached root, independent caller root and outstanding native job.
private def snapshot (g : CSharpX.Collector.Heap) (s : State) : String :=
  let held := if s.held then mask g.roots else 0
  let job := match s.phase with
    | .joined | .disposed => 0
    | _ => 1
  s!"{mask s.child}/{mask s.owner}/{s.handle.toNat}/{mask s.cache}/{held}/{job}"

private def scenario (edges mode path : Nat) : IO String := do
  let result := output (mode != 2) (some 0) (if mode = 1 then some 1 else none)
  let g : CSharpX.Collector.Heap := {
    objects := [2, 1, 0]
    roots := roots result
    children := fun i => [0, 1, 2].filter (fun j => edges.testBit (3 * i + j))
  }
  let phases : List (List Event) := [
    [.park, .collect (path != 0)],
    [.resume, .finish, .publish],
    [if path < 2 then .collect false else if path = 2 then .collect true else .wait],
    [if path < 2 then .collect false else .wait],
    if path = 4 then [.release, .collect true] else [.collect false],
    [.release, .collect false]
  ]
  let mut s := start g
  let mut observations := []
  for phase in phases do
    for event in phase do
      let some t := advance g s event | throw (IO.userError "invalid handoff trace")
      s := t
    observations := snapshot g s :: observations
  return String.intercalate " " observations.reverse

def main : IO Unit := do
  for edges in [:512] do
    for mode in [:3] do
      for path in [:5] do
        IO.println s!"task {edges} {mode} {path}\t{← scenario edges mode path}"
