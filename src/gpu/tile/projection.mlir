    %lo = arith.constant 0 : index
    %step = arith.constant 1 : index
    %four = arith.constant 4 : index
    %limit = arith.constant 2147483647 : index
    %zero = arith.constant 0.0 : f32
    %one = arith.constant 1.0 : f32
    %rows = arith.index_castui %arg4 : i32 to index
    %valid_rows = arith.cmpi ule, %rows, %limit : index
    cf.assert %valid_rows, "negative projection dimension"
    %k = arith.index_castui %arg5 : i32 to index
    %valid_k = arith.cmpi ule, %k, %limit : index
    cf.assert %valid_k, "negative projection dimension"
    %n = arith.index_castui %arg6 : i32 to index
    %valid_n = arith.cmpi ule, %n, %limit : index
    cf.assert %valid_n, "negative projection dimension"
    %outputs = arith.muli %rows, %n : index
    %run = arith.cmpi ne, %outputs, %lo : index
    scf.if %run {
      %inputs = arith.muli %rows, %k : index
      %weights = arith.muli %n, %k : index
      %fits_inputs = arith.cmpi ule, %inputs, %limit : index
      cf.assert %fits_inputs, "projection size overflow"
      %bytes_inputs = arith.muli %inputs, %four : index
      %fits_weights = arith.cmpi ule, %weights, %limit : index
      cf.assert %fits_weights, "projection size overflow"
      %bytes_weights = arith.muli %weights, %four : index
      %fits_outputs = arith.cmpi ule, %outputs, %limit : index
      cf.assert %fits_outputs, "projection size overflow"
      %bytes_outputs = arith.muli %outputs, %four : index
      %len3 = memref.dim %arg3, %lo : memref<?xf32>
      %fits3 = arith.cmpi ule, %outputs, %len3 : index
      cf.assert %fits3, "projection buffer too small"
      %p3 = memref.extract_aligned_pointer_as_index %arg3 : memref<?xf32> -> index
      %e3 = arith.addi %p3, %bytes_outputs : index
      %nowrap3 = arith.cmpi uge, %e3, %p3 : index
      cf.assert %nowrap3, "projection address overflow"
      %empty = arith.cmpi eq, %k, %lo : index
      %len0 = memref.dim %arg0, %lo : memref<?xf32>
      %fits0 = arith.cmpi ule, %inputs, %len0 : index
      cf.assert %fits0, "projection buffer too small"
      %p0 = memref.extract_aligned_pointer_as_index %arg0 : memref<?xf32> -> index
      %e0 = arith.addi %p0, %bytes_inputs : index
      %nowrap0 = arith.cmpi uge, %e0, %p0 : index
      cf.assert %nowrap0, "projection address overflow"
      %left0 = arith.cmpi ule, %e0, %p3 : index
      %right0 = arith.cmpi ule, %e3, %p0 : index
      %separate0 = arith.ori %left0, %right0 : i1
      %safe0 = arith.ori %separate0, %empty : i1
      cf.assert %safe0, "projection input and output overlap"
      %len1 = memref.dim %arg1, %lo : memref<?xf32>
      %fits1 = arith.cmpi ule, %weights, %len1 : index
      cf.assert %fits1, "projection buffer too small"
      %p1 = memref.extract_aligned_pointer_as_index %arg1 : memref<?xf32> -> index
      %e1 = arith.addi %p1, %bytes_weights : index
      %nowrap1 = arith.cmpi uge, %e1, %p1 : index
      cf.assert %nowrap1, "projection address overflow"
      %left1 = arith.cmpi ule, %e1, %p3 : index
      %right1 = arith.cmpi ule, %e3, %p1 : index
      %separate1 = arith.ori %left1, %right1 : i1
      %safe1 = arith.ori %separate1, %empty : i1
      cf.assert %safe1, "projection input and output overlap"
      %len2 = memref.dim %arg2, %lo : memref<?xf32>
      %fits2 = arith.cmpi ule, %weights, %len2 : index
      cf.assert %fits2, "projection buffer too small"
      %p2 = memref.extract_aligned_pointer_as_index %arg2 : memref<?xf32> -> index
      %e2 = arith.addi %p2, %bytes_weights : index
      %nowrap2 = arith.cmpi uge, %e2, %p2 : index
      cf.assert %nowrap2, "projection address overflow"
      %left2 = arith.cmpi ule, %e2, %p3 : index
      %right2 = arith.cmpi ule, %e3, %p2 : index
      %separate2 = arith.ori %left2, %right2 : i1
      %safe2 = arith.ori %separate2, %empty : i1
      cf.assert %safe2, "projection input and output overlap"
      scf.for %row = %lo to %rows step %step {
        %ix = arith.muli %row, %k : index
        %iy = arith.muli %row, %n : index
        scf.for %col = %lo to %n step %step {
          %iw = arith.muli %col, %k : index
          %dot:2 = scf.for %p = %lo to %k step %step iter_args(%g = %zero, %u = %zero) -> (f32, f32) {
            %at = arith.addi %ix, %p : index
            %wt = arith.addi %iw, %p : index
            %value = memref.load %arg0[%at] : memref<?xf32>
            %gate = memref.load %arg1[%wt] : memref<?xf32>
            %up = memref.load %arg2[%wt] : memref<?xf32>
            %gd = arith.mulf %value, %gate : f32
            %ud = arith.mulf %value, %up : f32
            %ng = arith.addf %g, %gd : f32
            %nu = arith.addf %u, %ud : f32
            scf.yield %ng, %nu : f32, f32
          }
          %neg = arith.negf %dot#0 : f32
          %exp = math.exp %neg : f32
          %den = arith.addf %one, %exp : f32
          %activated = arith.divf %dot#0, %den : f32
          %out = arith.mulf %activated, %dot#1 : f32
          %dst = arith.addi %iy, %col : index
          memref.store %out, %arg3[%dst] : memref<?xf32>
        }
      }
    }
