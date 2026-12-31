      scf.for %i = %lo to %m step %one {
        %left = arith.muli %i, %k : index
        %dst = arith.muli %i, %n : index
        scf.for %c = %lo to %n step %one {
          %right = arith.muli %c, %k : index
          %scale = memref.load %arg2[%c] : memref<?xf32>
          %sum = scf.for %j = %lo to %k step %one iter_args(%acc = %zero) -> (f32) {
            %ia = arith.addi %left, %j : index
            %ib = arith.addi %right, %j : index
            %x = memref.load %arg0[%ia] : memref<?xf32>
            %q = memref.load %arg1[%ib] : memref<?xi8>
            %v = arith.sitofp %q : i8 to f32
            %w = arith.mulf %v, %scale : f32
            %p = arith.mulf %x, %w : f32
            %next = arith.addf %acc, %p : f32
            scf.yield %next : f32
          }
          %ix = arith.addi %dst, %c : index
          memref.store %sum, %arg3[%ix] : memref<?xf32>
        }
      }
