    %lo = arith.constant 0 : index
    %step = arith.constant 1 : index
    %two = arith.constant 2 : index
    %limit = arith.constant 2147483647 : index
    %rows = arith.index_castui %arg4 : i32 to index
    %seq = arith.index_castui %arg5 : i32 to index
    %width = arith.index_castui %arg6 : i32 to index
    %rows_ok = arith.cmpi ule, %rows, %limit : index
    cf.assert %rows_ok, "negative row count"
    %seq_ok = arith.cmpi ule, %seq, %limit : index
    cf.assert %seq_ok, "negative sequence"
    %width_ok = arith.cmpi ule, %width, %limit : index
    cf.assert %width_ok, "negative width"
    %odd = arith.remui %width, %two : index
    %even = arith.cmpi eq, %odd, %lo : index
    cf.assert %even, "RoPE needs channel pairs"
    %run = arith.cmpi ne, %rows, %lo : index
    scf.if %run {
      %has_seq = arith.cmpi ne, %seq, %lo : index
      cf.assert %has_seq, "empty sequence"
      %has_width = arith.cmpi ne, %width, %lo : index
      cf.assert %has_width, "empty row"
      %tail = arith.remui %rows, %seq : index
      %whole = arith.cmpi eq, %tail, %lo : index
      cf.assert %whole, "partial sequence"
      %span = arith.divui %width, %two : index
      %pair_stride = arith.select %interleaved, %two, %step : index
      %partner = arith.select %interleaved, %step, %span : index
      %pitch = arith.addi %content, %width : index
      %n = arith.muli %rows, %pitch : index
      %fits = arith.cmpi ule, %n, %limit : index
      cf.assert %fits, "rotary dimensions overflow"
      %coeffs = arith.muli %seq, %span : index
      %nx = memref.dim %arg0, %lo : memref<?xf32>
      %nc = memref.dim %arg1, %lo : memref<?xf32>
      %ns = memref.dim %arg2, %lo : memref<?xf32>
      %ny = memref.dim %arg3, %lo : memref<?xf32>
      %in = arith.cmpi ule, %n, %nx : index
      cf.assert %in, "rotary input too small"
      %cos = arith.cmpi ule, %coeffs, %nc : index
      cf.assert %cos, "cos table too small"
      %sin = arith.cmpi ule, %coeffs, %ns : index
      cf.assert %sin, "sin table too small"
      %out = arith.cmpi ule, %n, %ny : index
      cf.assert %out, "rotary output too small"
      scf.for %r = %lo to %rows step %step {
        %start = arith.muli %r, %pitch : index
        %base = arith.addi %start, %content : index
        %unit = arith.constant 1.0 : f32
        %scale = scf.if %normalize -> (f32) {
          %zero = arith.constant 0.0 : f32
          %ss = scf.for %i = %start to %base step %step iter_args(%total = %zero) -> (f32) {
            %v = memref.load %arg0[%i] : memref<?xf32>
            %squared = arith.mulf %v, %v : f32
            %next = arith.addf %total, %squared : f32
            scf.yield %next : f32
          }
          %integer = arith.index_cast %content : index to i32
          %divisor = arith.uitofp %integer : i32 to f32
          %mean = arith.divf %ss, %divisor : f32
          %regular = arith.addf %mean, %eps : f32
          %rms = math.sqrt %regular : f32
          %inv = arith.divf %unit, %rms : f32
          scf.yield %inv : f32
        } else {
          scf.yield %unit : f32
        }
        scf.for %j = %start to %base step %step {
          %item = memref.load %arg0[%j] : memref<?xf32>
          %normalized = arith.mulf %item, %scale : f32
          memref.store %normalized, %arg3[%j] : memref<?xf32>
        }
        %pos = arith.remui %r, %seq : index
        %table = arith.muli %pos, %span : index
        scf.for %j = %lo to %span step %step {
          %pair_index = arith.muli %j, %pair_stride : index
          %left = arith.addi %base, %pair_index : index
          %right = arith.addi %left, %partner : index
          %at = arith.addi %table, %j : index
          %a = memref.load %arg0[%left] : memref<?xf32>
          %b = memref.load %arg0[%right] : memref<?xf32>
          %c = memref.load %arg1[%at] : memref<?xf32>
          %s = memref.load %arg2[%at] : memref<?xf32>
          %ac = arith.mulf %a, %c : f32
          %bs = arith.mulf %b, %s : f32
          %as = arith.mulf %a, %s : f32
          %bc = arith.mulf %b, %c : f32
          %u = arith.subf %ac, %bs : f32
          %v = arith.addf %as, %bc : f32
          memref.store %u, %arg3[%left] : memref<?xf32>
          memref.store %v, %arg3[%right] : memref<?xf32>
        }
      }
    }
