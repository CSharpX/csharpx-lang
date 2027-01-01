      %max = arith.constant 0x7F7FFFFF : f32
      %min = arith.constant 0x00800000 : f32
      %unit = arith.constant 1.0 : f32
      %edge = arith.constant 127.0 : f32
      %half = arith.constant 0.5 : f32
      %one_i = arith.constant 1 : i32
      scf.for %i = %lo to %m step %one {
        %base = arith.muli %i, %k : index
        %peak = scf.for %j = %lo to %k step %one iter_args(%prev = %zero) -> (f32) {
          %ix = arith.addi %base, %j : index
          %v = memref.load %arg0[%ix] : memref<?xf32>
          %a = math.absf %v : f32
          %finite = arith.cmpf ole, %a, %max : f32
          %bigger = arith.cmpf ogt, %a, %prev : f32
          %choose = arith.andi %finite, %bigger : i1
          %next = arith.select %choose, %a, %prev : f32
          scf.yield %next : f32
        }
        %raw = arith.divf %peak, %edge : f32
        %small = arith.cmpf olt, %raw, %min : f32
        %normal = arith.select %small, %min, %raw : f32
        %zeroRow = arith.cmpf oeq, %peak, %zero : f32
        %scale = arith.select %zeroRow, %unit, %normal : f32
        memref.store %scale, %arg2[%i] : memref<?xf32>
        scf.for %j = %lo to %k step %one {
          %ix = arith.addi %base, %j : index
          %v = memref.load %arg0[%ix] : memref<?xf32>
          %scaled = arith.divf %v, %scale : f32
          %abs = math.absf %scaled : f32
          %nan = arith.cmpf uno, %abs, %abs : f32
          %clean = arith.select %nan, %zero, %abs : f32
          %clip = arith.cmpf ogt, %clean, %edge : f32
          %mag = arith.select %clip, %edge, %clean : f32
          // MathToLibm may request C23 roundevenf, absent in older libms.
          // The sanitized magnitude lies in [0, 127]. Round ties to even.
          %trunc = arith.fptoui %mag : f32 to i32
          %basef = arith.uitofp %trunc : i32 to f32
          %frac = arith.subf %mag, %basef : f32
          %lsb = arith.andi %trunc, %one_i : i32
          %odd = arith.cmpi eq, %lsb, %one_i : i32
          %tie = arith.cmpf oeq, %frac, %half : f32
          %higher = arith.cmpf ogt, %frac, %half : f32
          %tie_up = arith.andi %tie, %odd : i1
          %up = arith.ori %higher, %tie_up : i1
          %plus = arith.addf %basef, %unit : f32
          %near = arith.select %up, %plus, %basef : f32
          %neg = arith.negf %near : f32
          %lt = arith.cmpf olt, %scaled, %zero : f32
          %signed = arith.select %lt, %neg, %near : f32
          %code = arith.fptosi %signed : f32 to i8
          memref.store %code, %arg1[%ix] : memref<?xi8>
        }
      }
