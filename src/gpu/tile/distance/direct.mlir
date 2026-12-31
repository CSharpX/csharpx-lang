        %u = arith.muli %a, %k : index
        %v = arith.muli %b, %k : index
        %sum = scf.for %d = %lo to %k step %step iter_args(%s = %zero) -> (f32) {
          %ai = arith.addi %u, %d : index
          %bi2 = arith.addi %v, %d : index
          %x = memref.load %arg0[%ai] : memref<?xf32>
          %y = memref.load %arg1[%bi2] : memref<?xf32>
          %delta = arith.subf %x, %y : f32
          %square = arith.mulf %delta, %delta : f32
          %next = arith.addf %s, %square : f32
          scf.yield %next : f32
        }
        %result = math.sqrt %sum : f32
