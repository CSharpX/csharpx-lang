//! Sequential reference lowering. All dimensions remain runtime values.
use super::{Kind, RowPlan};

impl RowPlan {
    pub(in crate::gpu::tile) fn mlir(&self, out: &mut String) {
        out.push_str(
            r#"    %zero = arith.constant 0 : i32
    %lo = arith.constant 0 : index
    %step = arith.constant 1 : index
    %zero_f = arith.constant 0.0 : f32
    %rows_ok = arith.cmpi sge, %arg2, %zero : i32
    cf.assert %rows_ok, "negative row count"
    %cols_ok = arith.cmpi sge, %arg3, %zero : i32
    cf.assert %cols_ok, "negative column count"
    %empty = arith.cmpi eq, %arg2, %zero : i32
    %has_cols = arith.cmpi sgt, %arg3, %zero : i32
    %shape_ok = arith.ori %empty, %has_cols : i1
    cf.assert %shape_ok, "nonempty row requires columns"
    %rows = arith.index_castui %arg2 : i32 to index
    %cols = arith.index_castui %arg3 : i32 to index
    %n = arith.muli %rows, %cols : index
    %limit = arith.constant 2147483647 : index
    %fits = arith.cmpi ule, %n, %limit : index
    cf.assert %fits, "row dimensions overflow"
    %nx = memref.dim %arg0, %lo : memref<?xf32>
    %src_ok = arith.cmpi ule, %n, %nx : index
    cf.assert %src_ok, "row input too small"
"#,
        );
        out.push_str(if self.index_dtype.is_some() {
            "    %ny = memref.dim %arg1, %lo : memref<?xi64>\n"
        } else {
            "    %ny = memref.dim %arg1, %lo : memref<?xf32>\n"
        });
        out.push_str(if self.operation.full_output() {
            "    %dst_ok = arith.cmpi ule, %n, %ny : index\n"
        } else {
            "    %dst_ok = arith.cmpi ule, %rows, %ny : index\n"
        });
        if self.pair() {
            out.push_str("    %nv = memref.dim %arg4, %lo : memref<?xf32>\n    %values_ok = arith.cmpi ule, %rows, %nv : index\n    cf.assert %values_ok, \"row values too small\"\n");
        }
        if self.operation == Kind::CrossEntropy {
            out.push_str("    %nt = memref.dim %arg4, %lo : memref<?xi32>\n    %targets_ok = arith.cmpi ule, %rows, %nt : index\n    cf.assert %targets_ok, \"row targets too small\"\n");
        }
        if self.operation.columns() {
            // Same ABI as row reductions: output length first. The
            // stride between consecutive elements of one sum is %rows.
            out.push_str(
                r#"    cf.assert %dst_ok, "column output too small"
    scf.for %col = %lo to %rows step %step {
      %sum = scf.for %row = %lo to %cols step %step iter_args(%s = %zero_f) -> (f32) {
        %base = arith.muli %row, %rows : index
        %idx = arith.addi %base, %col : index
        %x = memref.load %arg0[%idx] : memref<?xf32>
        %next = arith.addf %s, %x : f32
        scf.yield %next : f32
      }
"#,
            );
            if self.operation == Kind::ColumnMean {
                out.push_str(
                    r#"      %length = arith.sitofp %arg3 : i32 to f32
      %mean = arith.divf %sum, %length : f32
      memref.store %mean, %arg1[%col] : memref<?xf32>
"#,
                );
            } else {
                out.push_str("      memref.store %sum, %arg1[%col] : memref<?xf32>\n");
            }
            out.push_str("    }\n");
            return;
        }
        out.push_str(
            r#"    cf.assert %dst_ok, "row output too small"
    scf.for %r = %lo to %rows step %step {
      %base = arith.muli %r, %cols : index
      %end = arith.addi %base, %cols : index
"#,
        );
        if self.extreme() {
            // Walk in increasing column order. A strict comparison preserves
            // ties and an existing NaN is never superseded.
            let cmp = if self.maximum() { "ogt" } else { "olt" };
            out.push_str(&format!(r#"      %first = memref.load %arg0[%base] : memref<?xf32>
      %after = arith.addi %base, %step : index
      %picked:2 = scf.for %j = %after to %end step %step iter_args(%best = %first, %at = %base) -> (f32, index) {{
        %v = memref.load %arg0[%j] : memref<?xf32>
        %better = arith.cmpf {cmp}, %v, %best : f32
        %nan = arith.cmpf uno, %v, %v : f32
        %ordered = arith.cmpf ord, %best, %best : f32
        %first_nan = arith.andi %nan, %ordered : i1
        %use = arith.ori %better, %first_nan : i1
        %next = arith.select %use, %v, %best : f32
        %next_at = arith.select %use, %j, %at : index
        scf.yield %next, %next_at : f32, index
      }}
"#));
            if self.index_dtype.is_some() {
                out.push_str(
                    r#"      %column = arith.subi %picked#1, %base : index
      %result = arith.index_castui %column : index to i64
      memref.store %result, %arg1[%r] : memref<?xi64>
"#,
                );
            }
            if self.pair() {
                out.push_str("      memref.store %picked#0, %arg4[%r] : memref<?xf32>\n");
            } else if self.index_dtype.is_none() {
                out.push_str("      memref.store %picked#0, %arg1[%r] : memref<?xf32>\n");
            }
            out.push_str("    }\n");
            return;
        }
        if self.operation == Kind::Prod {
            out.push_str(
                r#"      %one_f = arith.constant 1.0 : f32
      %product = scf.for %j = %base to %end step %step iter_args(%p = %one_f) -> (f32) {
        %x = memref.load %arg0[%j] : memref<?xf32>
        %next = arith.mulf %p, %x : f32
        scf.yield %next : f32
      }
      memref.store %product, %arg1[%r] : memref<?xf32>
    }
"#,
            );
            return;
        }
        if self.normalize() {
            out.push_str(
                r#"      %initial = memref.load %arg0[%base] : memref<?xf32>
      %top = scf.for %j = %base to %end step %step iter_args(%m = %initial) -> (f32) {
        %v = memref.load %arg0[%j] : memref<?xf32>
        %cmp = arith.cmpf ogt, %v, %m : f32
        %next_m = arith.select %cmp, %v, %m : f32
        scf.yield %next_m : f32
      }
"#,
            );
            if self.operation == Kind::LogSumExp {
                out.push_str(
                    r#"      %largest = arith.constant 0x7F7FFFFF : f32
      %mag = math.absf %top : f32
      %finite = arith.cmpf ole, %mag, %largest : f32
      %peak = arith.select %finite, %top, %zero_f : f32
"#,
                );
            } else if self.operation == Kind::SafeSoftmax {
                out.push_str(
                    r#"      %floor = arith.constant 0xFF7FFFFF : f32
      %below = arith.cmpf olt, %top, %floor : f32
      %peak = arith.select %below, %floor, %top : f32
"#,
                );
            } else {
                out.push_str("      %peak = arith.addf %top, %zero_f : f32\n");
            }
        }
        if self.normalize() && !self.operation.full_output() {
            self.log_reduction_mlir(out);
            return;
        }
        out.push_str(
            r#"      %sum = scf.for %j = %base to %end step %step iter_args(%s = %zero_f) -> (f32) {
        %x = memref.load %arg0[%j] : memref<?xf32>
"#,
        );
        if self.normalize() {
            out.push_str(
                r#"        %shift = arith.subf %x, %peak : f32
        %term = math.exp %shift : f32
        %added = arith.addf %s, %term : f32
"#,
            );
        } else if self.operation == Kind::SumSquares {
            out.push_str("        %square = arith.mulf %x, %x : f32\n        %added = arith.addf %s, %square : f32\n");
        } else {
            out.push_str("        %added = arith.addf %s, %x : f32\n");
        }
        out.push_str("        scf.yield %added : f32\n      }\n");
        match self.operation {
            Kind::Sum | Kind::SumSquares => {
                out.push_str("      memref.store %sum, %arg1[%r] : memref<?xf32>\n")
            }
            Kind::Mean => out.push_str(
                r#"      %width = arith.sitofp %arg3 : i32 to f32
      %mean = arith.divf %sum, %width : f32
      memref.store %mean, %arg1[%r] : memref<?xf32>
"#,
            ),
            op => {
                if op == Kind::SafeSoftmax {
                    out.push_str(
                        r#"      %one_f = arith.constant 1.0 : f32
      %masked = arith.cmpf oeq, %sum, %zero_f : f32
      %safe = arith.select %masked, %one_f, %sum : f32
"#,
                    );
                }
                if op == Kind::LogSoftmax {
                    out.push_str("      %log_sum = math.log %sum : f32\n");
                }
                out.push_str(
                    r#"      scf.for %j = %base to %end step %step {
        %x = memref.load %arg0[%j] : memref<?xf32>
        %shifted = arith.subf %x, %peak : f32
"#,
                );
                out.push_str(if op == Kind::SafeSoftmax {
                    "        %exp = math.exp %shifted : f32\n        %normalized = arith.divf %exp, %safe : f32\n"
                } else if op == Kind::Softmax {
                    "        %exp = math.exp %shifted : f32\n        %normalized = arith.divf %exp, %sum : f32\n"
                } else {
                    "        %normalized = arith.subf %shifted, %log_sum : f32\n"
                });
                out.push_str(
                    "        memref.store %normalized, %arg1[%j] : memref<?xf32>\n      }\n",
                );
            }
        }
        out.push_str("    }\n");
    }

    fn log_reduction_mlir(&self, out: &mut String) {
        // The reference is sequential. Accumulate in f64 to avoid an O(cols)
        // rounding drift at language-model vocabulary widths.
        out.push_str(
            r#"      %z = arith.constant 0.0 : f64
      %total = scf.for %j = %base to %end step %step iter_args(%s = %z) -> (f64) {
        %x = memref.load %arg0[%j] : memref<?xf32>
        %shift = arith.subf %x, %peak : f32
        %term = math.exp %shift : f32
        %wide = arith.extf %term : f32 to f64
        %added = arith.addf %s, %wide : f64
        scf.yield %added : f64
      }
      %sum = arith.truncf %total : f64 to f32
      %logsum = math.log %sum : f32
"#,
        );
        if self.operation == Kind::CrossEntropy {
            out.push_str(
                r#"      %target = memref.load %arg4[%r] : memref<?xi32>
      %valid = arith.cmpi ult, %target, %arg3 : i32
      %result = scf.if %valid -> (f32) {
        %col = arith.index_castui %target : i32 to index
        %at = arith.addi %base, %col : index
        %picked = memref.load %arg0[%at] : memref<?xf32>
        %delta = arith.subf %peak, %picked : f32
        %loss = arith.addf %delta, %logsum : f32
        scf.yield %loss : f32
      } else {
        scf.yield %zero_f : f32
      }
"#,
            );
        } else {
            out.push_str("      %result = arith.addf %peak, %logsum : f32\n");
        }
        out.push_str("      memref.store %result, %arg1[%r] : memref<?xf32>\n    }\n");
    }
}
