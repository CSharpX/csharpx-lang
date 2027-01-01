        %two = arith.constant 2.0 : f32
        %nx = memref.load %arg0[%a] : memref<?xf32>
        %ny = memref.load %arg1[%b] : memref<?xf32>
        %xy = memref.load %arg2[%i] : memref<?xf32>
        %double = arith.mulf %xy, %two : f32
        %partial = arith.subf %nx, %double : f32
        %raw = arith.addf %partial, %ny : f32
        %negative = arith.cmpf olt, %raw, %zero : f32
        %sq = arith.select %negative, %zero, %raw : f32
        %need_root = arith.cmpi eq, %mode, %lo : index
        %result = scf.if %need_root -> (f32) {
          %root = math.sqrt %sq : f32
          scf.yield %root : f32
        } else {
          scf.yield %sq : f32
        }
