//! Streaming reference with stable local online sums and a shard merge.
//! Two fixed-width accumulators are reused across rows and sequence lengths.
use super::{AttentionPlan, MAX, MIN_SPLIT, Result, WARPS, Write};

impl AttentionPlan {
    pub(in crate::gpu::tile) fn mlir(&self, out: &mut String) -> Result<()> {
        out.push_str(
            r#"    %lo = arith.constant 0 : index
    %one = arith.constant 1 : index
    %max = arith.constant 2147483647 : index
    %zero = arith.constant 0.0 : f32
    %floor = arith.constant 0xFF7FFFFF : f32
    %z = arith.constant 0 : i32
"#,
        );
        let args = self.shape_args[..7]
            .iter()
            .enumerate()
            .map(|(i, n)| (i + 4, n))
            .chain(
                self.view_args
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (i + 12, n)),
            );
        for (arg, name) in args {
            let cmp = match *name {
                "groups" | "kvHeads" | "depth" | "width" => "sgt",
                _ => "sge",
            };
            writeln!(
                out,
                "    %{name}_ok = arith.cmpi {cmp}, %arg{arg}, %z : i32"
            )?;
            writeln!(out, "    cf.assert %{name}_ok, \"invalid {name}\"")?;
            writeln!(
                out,
                "    %{name} = arith.index_castui %arg{arg} : i32 to index"
            )?;
        }
        writeln!(
            out,
            r#"    %capacity = arith.constant {MAX} : index
    %d_ok = arith.cmpi ule, %depth, %capacity : index
    cf.assert %d_ok, "attention key depth too large"
    %v_ok = arith.cmpi ule, %width, %capacity : index
    cf.assert %v_ok, "attention value width too large"
    %suffix_mode = arith.constant 2 : index
    %mode_ok = arith.cmpi ule, %causal, %suffix_mode : index
    cf.assert %mode_ok, "invalid causal flag"
    %is_causal = arith.cmpi ne, %causal, %lo : index
    %suffix = arith.cmpi eq, %causal, %suffix_mode : index
    %required = arith.select %suffix, %rows, %lo : index
    %fits_suffix = arith.cmpi ule, %required, %keys : index
    cf.assert %fits_suffix, "causal suffix exceeds key length"
    %suffix_start = arith.subi %keys, %required : index
    %prefix_length = arith.select %suffix, %suffix_start, %lo : index
    %rem = arith.remui %heads, %groups : index
    %divides = arith.cmpi eq, %rem, %lo : index
    cf.assert %divides, "incomplete attention group"
    %nq = arith.muli %heads, %rows : index
    %work = arith.cmpi ne, %nq, %lo : index
    scf.if %work {{
      %kv = arith.divui %heads, %groups : index
      %nk = arith.muli %kv, %keys : index
      %d = arith.maxui %depth, %width : index
      %limit = arith.divui %max, %d : index
      %q_ok = arith.cmpi ule, %nq, %limit : index
      cf.assert %q_ok, "attention query extent overflow"
      %k_ok = arith.cmpi ule, %nk, %limit : index
      cf.assert %k_ok, "attention key extent overflow""#
        )?;
        let strided = self.view_args.is_some();
        if strided {
            out.push_str(
                r#"      %subgroup = arith.remui %kv, %kvHeads : index
      %whole = arith.cmpi eq, %subgroup, %lo : index
      cf.assert %whole, "incomplete KV batch"
      %batches = arith.divui %kv, %kvHeads : index
      %qHeads = arith.muli %kvHeads, %groups : index
"#,
            );
        }
        for (arg, (rows, cols)) in [
            ("nq", "depth"),
            ("nk", "depth"),
            ("nk", "width"),
            ("nq", "width"),
        ]
        .iter()
        .enumerate()
        {
            writeln!(
                out,
                "      %len{arg} = memref.dim %arg{arg}, %lo : memref<?xf32>"
            )?;
            if strided && arg < 3 {
                validate_view(out, arg, cols)?;
                continue;
            }
            writeln!(
                out,
                "      %need{arg} = arith.muli %{rows}, %{cols} : index"
            )?;
            writeln!(
                out,
                "      %fits{arg} = arith.cmpi ule, %need{arg}, %len{arg} : index"
            )?;
            writeln!(
                out,
                "      cf.assert %fits{arg}, \"attention buffer {arg} too small\""
            )?;
        }
        let (row_address, token_address) = if strided {
            (STRIDED_ROW, STRIDED_TOKEN)
        } else {
            (DENSE_ROW, DENSE_TOKEN)
        };
        writeln!(
            out,
            r#"      %acc = memref.alloca() : memref<{MAX}xf32>
      %part_acc = memref.alloca() : memref<{MAX}xf32>
      %threshold = arith.constant {MIN_SPLIT} : index
      %warps = arith.constant {WARPS} : index
      %long = arith.cmpi uge, %keys, %threshold : index
      %single = arith.cmpi eq, %rows, %one : index
      %unmasked = arith.cmpi eq, %causal, %lo : index
      %decode = arith.andi %single, %unmasked : i1
      %split = arith.andi %decode, %long : i1
      %shards = arith.select %split, %warps, %one : index
      scf.for %row = %lo to %nq step %one {{
        %h = arith.divui %row, %rows : index
        %pos = arith.remui %row, %rows : index
        %absolute = arith.addi %pos, %prefix_length : index
        %end = arith.addi %absolute, %one : index
        %upper = arith.minui %end, %keys : index
        %count = arith.select %is_causal, %upper, %keys : index
{row_address}
        %y = arith.muli %row, %width : index
        scf.for %c = %lo to %width step %one {{
          memref.store %zero, %acc[%c] : memref<{MAX}xf32>
        }}
        %last:2 = scf.for %part = %lo to %shards step %one iter_args(%high = %floor, %denom = %zero) -> (f32, f32) {{
          %before_part = arith.muli %count, %part : index
          %after_part = arith.addi %before_part, %count : index
          %first = arith.divui %before_part, %shards : index
          %stop = arith.divui %after_part, %shards : index
          scf.for %c = %lo to %width step %one {{
            memref.store %zero, %part_acc[%c] : memref<{MAX}xf32>
          }}
          %local:2 = scf.for %j = %first to %stop step %one iter_args(%peak = %floor, %sum = %zero) -> (f32, f32) {{
{token_address}
            %dot = scf.for %d0 = %lo to %depth step %one iter_args(%partial = %zero) -> (f32) {{
              %qi = arith.addi %q, %d0 : index
              %ki = arith.addi %k, %d0 : index
              %a = memref.load %arg0[%qi] : memref<?xf32>
              %b = memref.load %arg1[%ki] : memref<?xf32>
              %prod = arith.mulf %a, %b : f32
              %next = arith.addf %partial, %prod : f32
              scf.yield %next : f32
            }}
            %score = arith.mulf %dot, %arg11 : f32
            %bigger = arith.cmpf ogt, %score, %peak : f32
            %hi = arith.select %bigger, %score, %peak : f32
            %before = arith.subf %peak, %hi : f32
            %delta = arith.subf %score, %hi : f32
            %alpha = math.exp %before : f32
            %w = math.exp %delta : f32
            %prior = arith.mulf %sum, %alpha : f32
            %total = arith.addf %prior, %w : f32
            scf.for %c = %lo to %width step %one {{
              %vi = arith.addi %v, %c : index
              %val = memref.load %arg2[%vi] : memref<?xf32>
              %old = memref.load %part_acc[%c] : memref<{MAX}xf32>
              %scaled = arith.mulf %old, %alpha : f32
              %inc = arith.mulf %val, %w : f32
              %new = arith.addf %scaled, %inc : f32
              memref.store %new, %part_acc[%c] : memref<{MAX}xf32>
            }}
            scf.yield %hi, %total : f32, f32
          }}
          %larger = arith.cmpf ogt, %local#0, %high : f32
          %new_peak = arith.select %larger, %local#0, %high : f32
          %old_shift = arith.subf %high, %new_peak : f32
          %new_shift = arith.subf %local#0, %new_peak : f32
          %old_factor = math.exp %old_shift : f32
          %new_factor = math.exp %new_shift : f32
          %old_total = arith.mulf %denom, %old_factor : f32
          %new_total = arith.mulf %local#1, %new_factor : f32
          %merged_total = arith.addf %old_total, %new_total : f32
          scf.for %c = %lo to %width step %one {{
            %left = memref.load %acc[%c] : memref<{MAX}xf32>
            %right = memref.load %part_acc[%c] : memref<{MAX}xf32>
            %prev = arith.mulf %left, %old_factor : f32
            %next_part = arith.mulf %right, %new_factor : f32
            %merged = arith.addf %prev, %next_part : f32
            memref.store %merged, %acc[%c] : memref<{MAX}xf32>
          }}
          scf.yield %new_peak, %merged_total : f32, f32
        }}
        %empty = arith.cmpf oeq, %last#1, %zero : f32
        scf.for %c = %lo to %width step %one {{
          %yi = arith.addi %y, %c : index
          %numerator = memref.load %acc[%c] : memref<{MAX}xf32>
          %normal = arith.divf %numerator, %last#1 : f32
          %output = arith.select %empty, %zero, %normal : f32
          memref.store %output, %arg3[%yi] : memref<?xf32>
        }}
      }}
    }}"#
        )?;
        Ok(())
    }
}

// Every partial sum is bounded before adding the next product. Memref
// lengths additionally constrain the capacities supplied by the host.
fn validate_view(out: &mut String, arg: usize, width: &str) -> Result<()> {
    let (p, heads, rows) = [
        ("q", "qHeads", "rows"),
        ("k", "kvHeads", "keys"),
        ("v", "kvHeads", "keys"),
    ][arg];
    writeln!(
        out,
        r#"      %{p}Bounded = arith.cmpi ule, %{p}Capacity, %len{arg} : index
      cf.assert %{p}Bounded, "attention buffer {arg} too small"
      %{p}Read = arith.cmpi ne, %{rows}, %lo : index
      scf.if %{p}Read {{
        %{p}Start = arith.addi %{p}Offset, %{width} : index
        %{p}Initial = arith.cmpi ule, %{p}Start, %{p}Capacity : index
        cf.assert %{p}Initial, "attention {p} origin exceeds capacity""#
    )?;
    let mut prior = "Start";
    for (step, size) in [("Batch", "batches"), ("Head", heads), ("Row", rows)] {
        writeln!(
            out,
            r#"        %{p}{step}Last = arith.subi %{size}, %one : index
        %{p}{step}Delta = arith.muli %{p}{step}Last, %{p}{step} : index
        %{p}{step}End = arith.addi %{p}{prior}, %{p}{step}Delta : index
        %{p}{step}Fits = arith.cmpi ule, %{p}{step}End, %{p}Capacity : index
        cf.assert %{p}{step}Fits, "attention {p} {step} exceeds capacity""#
        )?;
        prior = match step {
            "Batch" => "BatchEnd",
            "Head" => "HeadEnd",
            _ => "RowEnd",
        };
    }
    writeln!(out, "      }}")?;
    Ok(())
}

const DENSE_ROW: &str = r#"        %kh = arith.divui %h, %groups : index
        %base = arith.muli %kh, %keys : index
        %q = arith.muli %row, %depth : index"#;

const DENSE_TOKEN: &str = r#"            %idx = arith.addi %base, %j : index
            %k = arith.muli %idx, %depth : index
            %v = arith.muli %idx, %width : index"#;

const STRIDED_ROW: &str = r#"        %batch = arith.divui %h, %qHeads : index
        %qh = arith.remui %h, %qHeads : index
        %kh = arith.divui %qh, %groups : index
        %qb = arith.muli %batch, %qBatch : index
        %kb = arith.muli %batch, %kBatch : index
        %vb = arith.muli %batch, %vBatch : index
        %qa = arith.addi %qb, %qOffset : index
        %ka = arith.addi %kb, %kOffset : index
        %va = arith.addi %vb, %vOffset : index
        %qhs = arith.muli %qh, %qHead : index
        %khs = arith.muli %kh, %kHead : index
        %vhs = arith.muli %kh, %vHead : index
        %qbase = arith.addi %qa, %qhs : index
        %kbase = arith.addi %ka, %khs : index
        %vbase = arith.addi %va, %vhs : index
        %qr = arith.muli %pos, %qRow : index
        %q = arith.addi %qbase, %qr : index"#;

const STRIDED_TOKEN: &str = r#"            %kr = arith.muli %j, %kRow : index
            %vr = arith.muli %j, %vRow : index
            %k = arith.addi %kbase, %kr : index
            %v = arith.addi %vbase, %vr : index"#;
