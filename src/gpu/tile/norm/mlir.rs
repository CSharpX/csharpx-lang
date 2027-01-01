use super::{NormPlan, Result, Write};

impl NormPlan {
    pub(in crate::gpu::tile) fn mlir(&self, out: &mut String) -> Result<()> {
        let n = self.buffers.len();
        out.push_str("    %zero = arith.constant 0 : i32\n    %lo = arith.constant 0 : index\n    %step = arith.constant 1 : index\n    %limit = arith.constant 2147483647 : index\n    %f0 = arith.constant 0.0 : f32\n    %one = arith.constant 1.0 : f32\n");
        for (arg, dim) in [(n, "rows"), (n + 1, "width")] {
            writeln!(
                out,
                "    %{dim}_ok = arith.cmpi sge, %arg{arg}, %zero : i32\n    cf.assert %{dim}_ok, \"negative norm {dim}\"\n    %{dim} = arith.index_castui %arg{arg} : i32 to index"
            )?;
        }
        if self.moments() {
            out.push_str("    %maxcorr = arith.constant 1 : i32\n    %validcorr = arith.cmpi ule, %arg5, %maxcorr : i32\n    cf.assert %validcorr, \"moment correction must be zero or one\"\n");
        }
        writeln!(
            out,
            r#"    %nonempty = arith.cmpi ne, %rows, %lo : index
    scf.if %nonempty {{
      %positive = arith.cmpi ne, %width, %lo : index
      cf.assert %positive, "norm needs nonempty rows"
      %count = arith.muli %rows, %width : index
      %fits = arith.cmpi ule, %count, %limit : index
      cf.assert %fits, "norm element count overflow"
      %widthf = arith.sitofp %arg{} : i32 to f32"#,
            n + 1
        )?;
        for (i, &b) in self.buffers.iter().enumerate() {
            let len = Self::length(b, "count");
            writeln!(
                out,
                "      %cap{i} = memref.dim %arg{i}, %lo : memref<?xf32>\n      %fits{i} = arith.cmpi ule, %{len}, %cap{i} : index\n      cf.assert %fits{i}, \"normalization buffer {i} too small\""
            )?;
        }
        out.push_str("      scf.for %r = %lo to %rows step %step {\n        %base = arith.muli %r, %width : index\n");
        if self.moments() {
            return self.moments_mlir(out);
        }
        if self.centered {
            out.push_str(r#"        %sum = scf.for %j = %lo to %width step %step iter_args(%acc = %f0) -> (f32) {
          %i = arith.addi %base, %j : index
          %x = memref.load %arg0[%i] : memref<?xf32>
          %next = arith.addf %acc, %x : f32
          scf.yield %next : f32
        }
        %mean = arith.divf %sum, %widthf : f32
"#);
        }
        out.push_str(
            r#"        %ss = scf.for %j = %lo to %width step %step iter_args(%ac = %f0) -> (f32) {
          %at = arith.addi %base, %j : index
          %v = memref.load %arg0[%at] : memref<?xf32>
"#,
        );
        let value = if self.residual {
            out.push_str("          %res = memref.load %arg1[%at] : memref<?xf32>\n          %s = arith.addf %v, %res : f32\n          memref.store %s, %arg3[%at] : memref<?xf32>\n");
            "%s"
        } else if self.centered {
            out.push_str("          %diff = arith.subf %v, %mean : f32\n");
            "%diff"
        } else {
            "%v"
        };
        let data = if self.residual { 3 } else { 0 };
        writeln!(
            out,
            r#"          %sq = arith.mulf {value}, {value} : f32
          %add = arith.addf %ac, %sq : f32
          scf.yield %add : f32
        }}
        %ms = arith.divf %ss, %widthf : f32
        %biased = arith.addf %ms, %arg{} : f32
        %root = math.sqrt %biased : f32
        %scale = arith.divf %one, %root : f32
        scf.for %col = %lo to %width step %step {{
          %addr = arith.addi %base, %col : index
          %raw = memref.load %arg{data}[%addr] : memref<?xf32>"#,
            n + 2
        )?;
        let source = if self.centered {
            out.push_str("          %deviation = arith.subf %raw, %mean : f32\n");
            "%deviation"
        } else {
            "%raw"
        };
        writeln!(out, "          %norm = arith.mulf {source}, %scale : f32")?;
        let mut result = "%norm";
        if let Some(i) = self.buffers.iter().position(|b| *b == "weight") {
            writeln!(
                out,
                "          %weight = memref.load %arg{i}[%col] : memref<?xf32>\n          %scaled = arith.mulf %norm, %weight : f32"
            )?;
            result = "%scaled";
        }
        if self.has("bias") {
            out.push_str("          %bias = memref.load %arg2[%col] : memref<?xf32>\n          %affine = arith.addf %scaled, %bias : f32\n");
            result = "%affine";
        }
        writeln!(
            out,
            "          memref.store {result}, %arg{}[%addr] : memref<?xf32>\n        }}\n      }}\n    }}",
            n - 1
        )?;
        Ok(())
    }

    fn moments_mlir(&self, out: &mut String) -> Result<()> {
        out.push_str(
            r#"        %pivot = memref.load %arg0[%base] : memref<?xf32>
        %sum = scf.for %j = %lo to %width step %step iter_args(%acc = %f0) -> (f32) {
          %i = arith.addi %base, %j : index
          %x = memref.load %arg0[%i] : memref<?xf32>
          %shifted = arith.subf %x, %pivot : f32
          %next = arith.addf %acc, %shifted : f32
          scf.yield %next : f32
        }
        %center = arith.divf %sum, %widthf : f32
        %avg = arith.addf %pivot, %center : f32
        %single = arith.cmpi eq, %width, %step : index
        %mean = arith.select %single, %pivot, %avg : f32
        %ss = scf.for %j = %lo to %width step %step iter_args(%acc = %f0) -> (f32) {
          %i = arith.addi %base, %j : index
          %x = memref.load %arg0[%i] : memref<?xf32>
          %shifted = arith.subf %x, %pivot : f32
          %diff = arith.subf %shifted, %center : f32
          %sq = arith.mulf %diff, %diff : f32
          %next = arith.addf %acc, %sq : f32
          scf.yield %next : f32
        }
        %den = arith.subi %arg4, %arg5 : i32
        %denf = arith.sitofp %den : i32 to f32
        %variance = arith.divf %ss, %denf : f32
"#,
        );
        let value = if self.standard() {
            out.push_str("        %std = math.sqrt %variance : f32\n");
            "%std"
        } else {
            "%variance"
        };
        writeln!(
            out,
            "        memref.store {value}, %arg1[%r] : memref<?xf32>\n        memref.store %mean, %arg2[%r] : memref<?xf32>\n      }}\n    }}"
        )?;
        Ok(())
    }
}
