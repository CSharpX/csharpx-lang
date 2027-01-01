    %content = arith.index_castui %arg7 : i32 to index
    %first = arith.constant 1 : index
    %max_prefix = arith.constant 256 : index
    %narrow = arith.cmpi ule, %content, %max_prefix : index
    %nonempty = arith.cmpi uge, %content, %first : index
    %valid_prefix = arith.andi %narrow, %nonempty : i1
    cf.assert %valid_prefix, "MLA content must be in 1..256"
    %one_i32 = arith.constant 1 : i32
    %mode = arith.cmpi ule, %arg8, %one_i32 : i32
    cf.assert %mode, "MLA normalize must be zero or one"
    %normalize = arith.cmpi eq, %arg8, %one_i32 : i32
    %min_eps = arith.constant 0.0 : f32
    %max_eps = arith.constant 0x7F7FFFFF : f32
    %nonnegative = arith.cmpf oge, %arg9, %min_eps : f32
    %finite = arith.cmpf ole, %arg9, %max_eps : f32
    %valid_eps = arith.andi %nonnegative, %finite : i1
    cf.assert %valid_eps, "MLA epsilon must be finite and nonnegative"
    %eps = arith.addf %arg9, %min_eps : f32
