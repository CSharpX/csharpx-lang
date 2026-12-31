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
    %ny = memref.dim %arg1, %lo : memref<?xf32>
    %src_ok = arith.cmpi ule, %n, %nx : index
    cf.assert %src_ok, "row input too small"
"#,
        );
        out.push_str(if self.normalize() {
            "    %dst_ok = arith.cmpi ule, %n, %ny : index\n"
        } else {
            "    %dst_ok = arith.cmpi ule, %rows, %ny : index\n"
        });
        out.push_str(
            r#"    cf.assert %dst_ok, "row output too small"
    scf.for %r = %lo to %rows step %step {
      %base = arith.muli %r, %cols : index
      %end = arith.addi %base, %cols : index
"#,
        );
        if self.normalize() {
            out.push_str(
                r#"      %initial = memref.load %arg0[%base] : memref<?xf32>
      %peak = scf.for %j = %base to %end step %step iter_args(%m = %initial) -> (f32) {
        %v = memref.load %arg0[%j] : memref<?xf32>
        %cmp = arith.cmpf ogt, %v, %m : f32
        %next_m = arith.select %cmp, %v, %m : f32
        scf.yield %next_m : f32
      }
"#,
            );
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
        } else {
            out.push_str("        %added = arith.addf %s, %x : f32\n");
        }
        out.push_str("        scf.yield %added : f32\n      }\n");
        match self.operation {
            Kind::Sum => out.push_str("      memref.store %sum, %arg1[%r] : memref<?xf32>\n"),
            Kind::Mean => out.push_str(
                r#"      %width = arith.sitofp %arg3 : i32 to f32
      %mean = arith.divf %sum, %width : f32
      memref.store %mean, %arg1[%r] : memref<?xf32>
"#,
            ),
            op => {
                if op == Kind::LogSoftmax {
                    out.push_str("      %log_sum = math.log %sum : f32\n");
                }
                out.push_str(
                    r#"      scf.for %j = %base to %end step %step {
        %x = memref.load %arg0[%j] : memref<?xf32>
        %shifted = arith.subf %x, %peak : f32
"#,
                );
                out.push_str(if op == Kind::Softmax {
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
}
