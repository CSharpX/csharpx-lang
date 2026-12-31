      %max = arith.constant 0x7F7FFFFF : f32
      %min = arith.constant 0x00800000 : f32
      %unit = arith.constant 1.0 : f32
      %edge = arith.constant 127.0 : f32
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
          %near = math.roundeven %mag : f32
          %neg = arith.negf %near : f32
          %lt = arith.cmpf olt, %scaled, %zero : f32
          %signed = arith.select %lt, %neg, %near : f32
          %code = arith.fptosi %signed : f32 to i8
          memref.store %code, %arg1[%ix] : memref<?xi8>
        }
      }
