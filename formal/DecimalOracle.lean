import Decimal
open CSharpX.Decimal

-- The oracle uses unbounded natural arithmetic. It never executes the
-- packed conversion, UInt64 recurrence or machine guard under test.
private def space (b : UInt8) : Bool := b == 32 || (9 ≤ b && b ≤ 13)
private def digit (b : UInt8) : Bool := 48 ≤ b && b ≤ 57

private def result (bs : List UInt8) (bits : Int) (part : Bool) : String := Id.run do
  let signed := bits == 32 || bits == 64
  let trimmed := if part then bs else bs.dropWhile space
  let sign := (!part || signed) && (trimmed.head? == some 43 || trimmed.head? == some 45)
  let neg := sign && trimmed.head? == some 45
  let field := trimmed.drop sign.toNat
  let digits := field.takeWhile digit
  let failCount := if part then "0" else "-1"
  if digits.isEmpty || (!part && !(field.dropWhile digit).all space) then
    return s!"1 0 {failCount}"
  let n := math 0 digits
  let limit := if signed then 2 ^ (bits.natAbs - 1) - 1 + neg.toNat
    else if neg then 0 else 2 ^ bits.natAbs - 1
  if n > limit then return s!"2 0 {failCount}"
  let value := if neg then (2 ^ 64 - n) % 2 ^ 64 else n
  let consumed := if part then toString (digits.length + sign.toNat) else "-1"
  return s!"0 {value} {consumed}"

private def emit (bits : Int) (offset : Nat) (bs : List UInt8) : IO Unit := do
  let input := String.intercalate " " (["decimal", toString bits, toString offset,
    toString bs.length] ++ bs.map toString)
  let ds := (bs.take 8).takeWhile digit
  let value := math 0 ds
  let fullWord := if ds.length == 8 then s!"{value} " else "invalid "
  let word := if bs.length < 8 then "" else s!"{ds.length} {value} {fullWord}"
  IO.println s!"{input}\t{word}{result bs bits false} {result bs bits true}"

private def octets (s : String) : List UInt8 := s.toUTF8.data.toList

def main : IO Unit := do
  for lane in [:8] do
    for b in [:256] do
      emit 32 (lane + 1) ((octets "18395026").set lane (UInt8.ofNat b))
    -- Bad digits can propagate carries and borrows through higher lanes.
    for bad in [0, 47, 58, 127, 128, 185, 186, 255] do
      emit (-32) (lane + 1) (List.replicate lane 57 ++ [bad] ++ List.replicate (7 - lane) 47)
  let strings := ["", " ", "+", "-", "0", "-0", "+0", "1", "-1", "1x", "255", "256",
    "-255", "00000255", "00000256", "00000000", "99999999", "10000000", "10000001",
    "999999999", "1000000000", "2147483647", "-2147483648", "-2147483649", "2147483648",
    "4294967295", "4294967296", "9223372036854775807", "-9223372036854775808",
    "9223372036854775808", "-9223372036854775809", "18446744073709551615", "18446744073709551616",
    "18446744073709551616x", "18446744073709551615123456789 ", "  12345  ", "\r\n-8\t",
    "12345678x", "+9876543210/", "000000000000000000000001", "1 1", "01234567\t9"]
  let extras : List (List UInt8) := [[0], [49, 0, 50], [43, 0], [45, 255, 0],
    List.replicate 200 57, List.replicate 200 48 ++ [57], List.replicate 200 57 ++ [0]]
  for bits in [8, 32, -32, 64, -64] do
    for bs in strings.map octets ++ extras do
      emit bits 3 bs
