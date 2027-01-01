    %lo = arith.constant 0 : index
    %step = arith.constant 1 : index
    %limit = arith.constant 2147483647 : index
    %zero = arith.constant 0.0 : f32
    %batches = arith.index_castui %arg3 : i32 to index
    %rows = arith.index_castui %arg4 : i32 to index
    %cols = arith.index_castui %arg5 : i32 to index
    %mode = arith.index_castui %arg6 : i32 to index
    %v0 = arith.cmpi ule, %batches, %limit : index
    %v1 = arith.cmpi ule, %rows, %limit : index
    %v2 = arith.cmpi ule, %cols, %limit : index
    %v3 = arith.cmpi ule, %mode, %limit : index
    cf.assert %v0, "negative distance batch count"
    cf.assert %v1, "negative distance point count"
    cf.assert %v2, "negative distance center count"
    cf.assert %v3, "negative distance parameter"
    %left = arith.muli %batches, %rows : index
    %right = arith.muli %batches, %cols : index
    %present = arith.cmpi ne, %left, %lo : index
    %centers = arith.cmpi ne, %cols, %lo : index
    %run = arith.andi %present, %centers : i1
