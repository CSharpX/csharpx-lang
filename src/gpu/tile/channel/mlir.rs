//! Scalar, executable reference for the four channel operations. The
//! reduction coordinate j indexes samples in the statistic, never padding.
use super::{ChannelPlan, Eval, Grad, Norm, Params, Result, Write};

fn index(out: &mut String, tag: &str) {
    out.push_str(
        &r#"          %sample$ = arith.divui %j$, %spatial : index
          %within$ = arith.remui %j$, %spatial : index
          %plane$ = arith.muli %sample$, %channels : index
          %nc$ = arith.addi %plane$, %row : index
          %plane_base$ = arith.muli %nc$, %spatial : index
          %interleaved$ = arith.addi %plane_base$, %within$ : index
          %dense$ = arith.addi %base, %j$ : index
          %i$ = arith.select %by_channel, %interleaved$, %dense$ : index
          %flat_c$ = arith.divui %i$, %spatial : index
          %c$ = arith.remui %flat_c$, %channels : index
          %x$ = memref.load %arg0[%i$] : memref<?xf32>
"#
        .replace('$', tag),
    );
}

fn inverse(out: &mut String) {
    out.push_str(
        r#"        %is_zero = arith.cmpf oeq, %v, %f0 : f32
        %special = arith.andi %zero_guard, %is_zero : i1
        %plus = arith.addf %v, %arg11 : f32
        %den = math.sqrt %plus : f32
        %recip = arith.divf %f1, %den : f32
        %inv = arith.select %special, %f0, %recip : f32
"#,
    );
}

fn grad_input(out: &mut String, tag: &str) {
    index(out, tag);
    out.push_str(
        &r#"          %g$ = memref.load %arg1[%i$] : memref<?xf32>
          %weight$ = memref.load %arg2[%c$] : memref<?xf32>
          %w$ = arith.select %has_w, %weight$, %f1 : f32
          %d$ = arith.mulf %g$, %w$ : f32
          %dif$ = arith.subf %x$, %mean : f32
          %z$ = arith.mulf %dif$, %inv : f32
"#
        .replace('$', tag),
    );
}

impl ChannelPlan {
    pub(in crate::gpu::tile) fn mlir(&self, out: &mut String) -> Result<()> {
        out.push_str(
            r#"    %zero = arith.constant 0 : i32
    %lo = arith.constant 0 : index
    %one = arith.constant 1 : index
    %limit = arith.constant 2147483647 : index
    %f0 = arith.constant 0.0 : f32
    %f1 = arith.constant 1.0 : f32
    %limit_flags = arith.constant 15 : i32
    %flags_ok = arith.cmpi ule, %arg10, %limit_flags : i32
    cf.assert %flags_ok, "unknown normalization flags"
"#,
        );
        for (i, dim, cond) in [
            (6, "batch", "sge"),
            (7, "channels", "sgt"),
            (8, "spatial", "sgt"),
            (9, "groups", "sge"),
        ] {
            writeln!(
                out,
                "    %{dim}_ok = arith.cmpi {cond}, %arg{i}, %zero : i32\n    cf.assert %{dim}_ok, \"invalid {dim}\"\n    %{dim} = arith.index_castui %arg{i} : i32 to index"
            )?;
        }
        for (mask, label) in [(1, "has_w"), (2, "has_b"), (4, "constant"), (8, "fixed")] {
            writeln!(
                out,
                "    %mask{mask} = arith.constant {mask} : i32\n    %bit{mask} = arith.andi %arg10, %mask{mask} : i32\n    %{label} = arith.cmpi ne, %bit{mask}, %zero : i32"
            )?;
        }
        out.push_str(
            r#"    %across = arith.cmpi eq, %groups, %lo : index
    %effective = arith.select %across, %one, %groups : index
    %remainder = arith.remui %channels, %effective : index
    %valid = arith.cmpi eq, %remainder, %lo : index
    cf.assert %valid, "groups must divide channels"
    %per_group = arith.divui %channels, %effective : index
    %instance = arith.cmpi eq, %groups, %channels : index
    scf.if %constant {
      cf.assert %instance, "constant row rule requires InstanceNorm"
    }
    scf.if %fixed {
      cf.assert %across, "fixed statistics require per-channel buffers"
    }
    %eps_zero = arith.cmpf oeq, %arg11, %f0 : f32
    %zero_guard = arith.andi %eps_zero, %constant : i1
"#,
        );
        if self.operation == Eval {
            out.push_str("    cf.assert %across, \"evaluation needs channel statistics\"\n");
        }
        if self.operation == Norm {
            out.push_str("    %training = arith.cmpi eq, %bit8, %zero : i32\n    cf.assert %training, \"training computes its own statistics\"\n");
        }
        out.push_str(
            r#"    %active = arith.cmpi ne, %batch, %lo : index
    scf.if %active {
      %nc = arith.muli %batch, %channels : index
      %max_nc = arith.divui %limit, %spatial : index
      %safe = arith.cmpi ule, %nc, %max_nc : index
      cf.assert %safe, "channel normalization extent overflow"
      %count = arith.muli %nc, %spatial : index
      %ng = arith.muli %batch, %groups : index
      %stats = arith.select %across, %channels, %ng : index
"#,
        );
        for (i, b) in self.buffers.iter().enumerate() {
            let len = Self::len(b);
            writeln!(
                out,
                "      %cap{i} = memref.dim %arg{i}, %lo : memref<?xf32>\n      %fits{i} = arith.cmpi ule, %{len}, %cap{i} : index\n      cf.assert %fits{i}, \"channel buffer {i} too small\""
            )?;
        }
        let rows = if self.operation == Params {
            out.push_str("      %by_channel = arith.constant true\n");
            "channels"
        } else {
            out.push_str("      %by_channel = arith.cmpi eq, %groups, %lo : index\n");
            "stats"
        };
        writeln!(
            out,
            "      %width = arith.divui %count, %{rows} : index\n      %width_i = arith.index_cast %width : index to i32\n      %width_f = arith.sitofp %width_i : i32 to f32\n      scf.for %row = %lo to %{rows} step %one {{\n        %base = arith.muli %row, %width : index"
        )?;
        if self.operation == Params {
            out.push_str("        %dw, %db = scf.for %jp = %lo to %width step %one iter_args(%sw = %f0, %sb = %f0) -> (f32, f32) {\n");
            index(out, "p");
            out.push_str(
                r#"          %group = arith.divui %flat_cp, %per_group : index
          %stat = arith.select %across, %row, %group : index
          %mean = memref.load %arg2[%stat] : memref<?xf32>
          %v = memref.load %arg3[%stat] : memref<?xf32>
"#,
            );
            inverse(out);
            out.push_str(
                r#"          %g = memref.load %arg1[%ip] : memref<?xf32>
          %diff = arith.subf %xp, %mean : f32
          %z = arith.mulf %diff, %inv : f32
          %dot = arith.mulf %z, %g : f32
          %ww = arith.addf %sw, %dot : f32
          %bb = arith.addf %sb, %g : f32
          scf.yield %ww, %bb : f32, f32
        }
        memref.store %dw, %arg4[%row] : memref<?xf32>
        memref.store %db, %arg5[%row] : memref<?xf32>
      }
    }
"#,
            );
            return Ok(());
        }
        if self.operation == Norm {
            out.push_str(
                r#"        %b0 = arith.muli %row, %spatial : index
        %i0 = arith.select %across, %b0, %base : index
        %pivot = memref.load %arg0[%i0] : memref<?xf32>
        %sum = scf.for %ja = %lo to %width step %one iter_args(%prev_a = %f0) -> f32 {
"#,
            );
            index(out, "a");
            out.push_str(
                r#"          %da = arith.subf %xa, %pivot : f32
          %next_a = arith.addf %prev_a, %da : f32
          scf.yield %next_a : f32
        }
        %shift = arith.divf %sum, %width_f : f32
        %mean = arith.addf %pivot, %shift : f32
        %sum_sq = scf.for %jq = %lo to %width step %one iter_args(%prev_q = %f0) -> f32 {
"#,
            );
            index(out, "q");
            out.push_str(
                r#"          %dq0 = arith.subf %xq, %pivot : f32
          %dq = arith.subf %dq0, %shift : f32
          %sq = arith.mulf %dq, %dq : f32
          %next_q = arith.addf %prev_q, %sq : f32
          scf.yield %next_q : f32
        }
        %v = arith.divf %sum_sq, %width_f : f32
        memref.store %mean, %arg3[%row] : memref<?xf32>
        memref.store %v, %arg4[%row] : memref<?xf32>
"#,
            );
        } else {
            out.push_str("        %mean = memref.load %arg3[%row] : memref<?xf32>\n        %v = memref.load %arg4[%row] : memref<?xf32>\n");
        }
        inverse(out);
        if self.operation == Grad {
            out.push_str("        %ds, %dp = scf.for %jg = %lo to %width step %one iter_args(%sd = %f0, %sp = %f0) -> (f32, f32) {\n");
            grad_input(out, "g");
            out.push_str(
                r#"          %p = arith.mulf %dg, %zg : f32
          %sd1 = arith.addf %sd, %dg : f32
          %sp1 = arith.addf %sp, %p : f32
          scf.yield %sd1, %sp1 : f32, f32
        }
        %dm = arith.divf %ds, %width_f : f32
        %dot_mean = arith.divf %dp, %width_f : f32
        scf.for %jr = %lo to %width step %one {
"#,
            );
            grad_input(out, "r");
            out.push_str(
                r#"          %shifted = arith.subf %dr, %dm : f32
          %projection = arith.mulf %zr, %dot_mean : f32
          %corrected = arith.subf %shifted, %projection : f32
          %local = arith.select %fixed, %dr, %corrected : f32
          %result = arith.mulf %local, %inv : f32
"#,
            );
        } else {
            out.push_str("        scf.for %jr = %lo to %width step %one {\n");
            index(out, "r");
            out.push_str(
                r#"          %weight = memref.load %arg1[%cr] : memref<?xf32>
          %bias = memref.load %arg2[%cr] : memref<?xf32>
          %w = arith.select %has_w, %weight, %f1 : f32
          %b = arith.select %has_b, %bias, %f0 : f32
"#,
            );
            if self.operation == Eval {
                out.push_str(
                    r#"          %scale = arith.mulf %inv, %w : f32
          %part = arith.mulf %mean, %scale : f32
          %offset = arith.subf %b, %part : f32
          %prod = arith.mulf %xr, %scale : f32
          %result = arith.addf %prod, %offset : f32
"#,
                );
            } else {
                out.push_str(
                    r#"          %diff = arith.subf %xr, %mean : f32
          %z = arith.mulf %diff, %inv : f32
          %scaled = arith.mulf %z, %w : f32
          %result = arith.addf %scaled, %b : f32
"#,
                );
            }
        }
        out.push_str("          memref.store %result, %arg5[%ir] : memref<?xf32>\n        }\n      }\n    }\n");
        Ok(())
    }
}
