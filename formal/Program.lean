import Std
import X86.Base.Bits

/-!
A concrete evaluator for the closed scalar profile. This receives typed
syntax, including calls and contracts, independently of the symbolic
graph. Failure, falling through and insufficient fuel have no result.
The inductive expression language extends the constant/unary/binary
structure in Rattle's X86Demo.Compiler with CSharpX types and control flow.
-/
namespace CSharpX.Closed
open X86

inductive Ty where
  | boolean | u8 | i32 | u32 | i64 | u64
  deriving DecidableEq, BEq

def Ty.width : Ty → Nat
  | .boolean => 1
  | .u8 => 8
  | .i32 | .u32 => 32
  | .i64 | .u64 => 64

def Ty.signed : Ty → Bool
  | .i32 | .i64 => true
  | _ => false

structure Val where
  ty : Ty
  raw : Nat
  deriving DecidableEq, BEq

def Val.word (v : Val) := Bits.ofNat v.ty.width v.raw

def Val.number (v : Val) : Int :=
  if v.ty.signed then Bits.toInt v.word else Int.ofNat v.raw

def flag (b : Bool) : Val := ⟨.boolean, b.toNat⟩

def narrow (t : Ty) (checked : Bool) (n : Int) : Option Val := do
  let v : Val := ⟨t, (Bits.ofInt t.width n).toNat⟩
  if checked && v.number != n then none else some v

inductive Unary where
  | neg | complement | boolNot | convert (to : Ty)
inductive Binary where
  | add | sub | mul | div | rem | shl | shr | ushr | band | bor | bxor
  | eq | ne | lt | le | gt | ge | both | either

inductive Expr where
  | lit (ty : Ty) (bits : Nat)
  | load (slot : Nat)
  | un (op : Unary) (checked : Bool) (arg : Expr)
  | bin (op : Binary) (checked : Bool) (left right : Expr)
  | choose (cond yes no : Expr)
  | call (id : Nat) (args : List Expr)

inductive Statement where
  | assign (slot : Nat) (value : Expr)
  | discard (value : Expr)
  | branch (cond : Expr) (yes no : Statement)
  | seq (first rest : Statement)
  | ret (result : Expr)
  | skip

structure Fn where
  params : List Ty
  result : Ty
  pre : List Nat
  post : List Nat
  body : Statement

def unary (op : Unary) (checked : Bool) (a : Val) : Option Val :=
  match op with
  | .boolNot => if a.ty == .boolean then some (flag (a.raw == 0)) else none
  | .complement => some ⟨a.ty, (~~~a.word).toNat⟩
  | .neg => narrow a.ty checked (-a.number)
  | .convert t => narrow t checked a.number

def binary (op : Binary) (checked : Bool) (a b : Val) : Option Val := do
  let t := a.ty
  let x := a.number
  let y := b.number
  let n := b.raw % t.width
  let bits := a.word
  let rhs := Bits.ofNat t.width b.raw
  match op with
  | .shl => return ⟨t, (bits <<< n).toNat⟩
  | .shr => return ⟨t, (if t.signed then Bits.sshiftRight bits n else bits >>> n).toNat⟩
  | .ushr => return ⟨t, (bits >>> n).toNat⟩
  | _ => guard (t == b.ty)
  match op with
  | .add => narrow t checked (x + y)
  | .sub => narrow t checked (x - y)
  | .mul => narrow t checked (x * y)
  | .div | .rem =>
    guard (y != 0 && !(t.signed && x == -(2 ^ (t.width - 1) : Int) && y == -1))
    match op with
    | .div => narrow t true (x.tdiv y)
    | _ => narrow t true (x.tmod y)
  | .band => some ⟨t, (bits &&& rhs).toNat⟩
  | .bor => some ⟨t, (bits ||| rhs).toNat⟩
  | .bxor => some ⟨t, (bits ^^^ rhs).toNat⟩
  | .eq => some (flag (x == y))
  | .ne => some (flag (x != y))
  | .lt => some (flag (x <ᵇ y))
  | .le => some (flag (x ≤ᵇ y))
  | .gt => some (flag (y <ᵇ x))
  | .ge => some (flag (y ≤ᵇ x))
  | .both | .either => if t == .boolean then some b else none
  | _ => none

abbrev Env := List (Nat × Val)
abbrev Apply := Nat → List Val → Option Val

-- Structural fuel keeps reduction in the Lean kernel even for nested
-- call arguments. The parser's syntax depth bound is smaller than this.
def evalDepth (invoke : Apply) (env : Env) : Nat → Expr → Option Val
  | 0, _ => none
  | fuel+1, term =>
    match term with
    | .lit t bits => some ⟨t, (Bits.ofNat t.width bits).toNat⟩
    | .load slot => env.lookup slot
    | .un op checked e => do unary op checked (← evalDepth invoke env fuel e)
    | .bin op checked a b => do
      let x ← evalDepth invoke env fuel a
      match op with
      | .both => if x == flag false then return x
      | .either => if x == flag true then return x
      | _ => pure ()
      binary op checked x (← evalDepth invoke env fuel b)
    | .choose c y n => do
      let test ← evalDepth invoke env fuel c
      guard (test.ty == .boolean)
      if test.raw == 1 then evalDepth invoke env fuel y else evalDepth invoke env fuel n
    | .call id args => do invoke id (← args.mapM (evalDepth invoke env fuel))
def eval (invoke : Apply) (env : Env) := evalDepth invoke env 512

inductive Flow where
  | next (env : Env)
  | done (v : Val)

def execute (invoke : Apply) (env : Env) : Statement → Option Flow
  | .skip => some (.next env)
  | .assign slot e => do return .next ((slot, ← eval invoke env e) :: env)
  | .discard e => do
    let _ ← eval invoke env e
    return .next env
  | .ret e => do return .done (← eval invoke env e)
  | .seq a b => do
    match ← execute invoke env a with
    | .done v => return .done v
    | .next locals => execute invoke locals b
  | .branch c yes no => do
    let test ← eval invoke env c
    guard (test.ty == .boolean)
    if test.raw == 1 then execute invoke env yes else execute invoke env no

def contract (invoke : Apply) (args : List Val) (id : Nat) : Bool :=
  invoke id args == some (flag true)

def call (code : List Fn) : Nat → Apply
  | 0 => fun _ _ => none
  | k+1 => fun id args => do
    let f ← code[id]?
    guard (args.map Val.ty == f.params)
    let invoke := call code k
    guard (f.pre.all (contract invoke args))
    let env := (List.range args.length).zip args
    let .done result ← execute invoke env f.body | none
    guard (result.ty == f.result)
    guard (f.post.all (contract invoke (args ++ [result])))
    return result

def run (code : List Fn) (entry : Nat) : Option (Bits 32) := do
  let f ← code[entry]?
  guard (f.pre.isEmpty && !f.post.isEmpty && f.result == .i32)
  let result ← call code 32 entry []
  return Bits.ofNat 32 result.raw

theorem call_contracts {code : List Fn} {k id args v} (h : call code (k+1) id args = some v) :
    ∃ f, code[id]? = some f ∧ f.pre.all (contract (call code k) args) = true ∧
      execute (call code k) ((List.range args.length).zip args) f.body = some (.done v) ∧
      f.post.all (contract (call code k) (args ++ [v])) = true := by
  unfold call at h
  simp only [Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def] at h
  obtain ⟨f, hf, _, _, _, hp, flow, hb, h⟩ := h
  cases flow with
  | next => contradiction
  | done r =>
    simp only [Option.bind_eq_some_iff, Option.some.injEq] at h
    obtain ⟨_, _, _, hq, rfl⟩ := h
    refine ⟨f, hf, ?_, hb, ?_⟩
    · unfold guard at hp
      split at hp <;> first | assumption | contradiction
    · unfold guard at hq
      split at hq <;> first | assumption | contradiction

theorem run_entry {code : List Fn} {entry result} (h : run code entry = some result) :
    ∃ f v, code[entry]? = some f ∧ call code 32 entry [] = some v ∧
      f.pre.isEmpty = true ∧ f.post.isEmpty = false ∧
      f.post.all (contract (call code 31) [v]) = true ∧ result = Bits.ofNat 32 v.raw := by
  unfold run at h
  simp only [Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at h
  obtain ⟨f, hf, _, hguard, v, hv, rfl⟩ := h
  obtain ⟨g, hg, _, _, post⟩ := call_contracts hv
  rw [hf, Option.some.injEq] at hg
  subst g
  unfold guard at hguard
  split at hguard
  · rename_i ok
    simp only [Bool.and_eq_true, Bool.not_eq_true'] at ok
    exact ⟨f, v, hf, hv, ok.1.1, ok.1.2, post, rfl⟩
  · contradiction

end CSharpX.Closed
