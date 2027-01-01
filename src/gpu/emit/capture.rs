//! Host bindings for typed calls, runtime launches and portable graph nodes.
//! Narrow scalars widen at the bridge and occupy the low bytes of a slot.
//! The runtime copies the device representation into its own aligned argv.
use super::super::tile::AclProduct;
use super::{Backend, Type, host_type};
use anyhow::{Result, ensure};
use std::fmt::Write;

pub(super) struct Binding<'a> {
    pub backend: Backend,
    pub library: &'a str,
    pub name: &'a str,
    pub id: usize,
    pub tile: bool,
    pub grid: bool,
    pub grid_limit: Option<usize>,
    pub public: bool,
    pub trace: bool,
}

impl Binding<'_> {
    // Public raw handles keep their established numbering. A tile manages
    // its own launch shape and is only reachable by inspecting a graph.
    pub fn handle(&self) -> String {
        let value = self.id + 1;
        if self.tile {
            format!("new IntPtr(-{value}L)")
        } else {
            format!("new IntPtr({value})")
        }
    }

    pub fn emit(
        &self,
        out: &mut String,
        params: &[(Type, String)],
        aclnn: Option<AclProduct>,
        handles: &super::super::handles::Uses,
        symbols: &super::super::globals::Globals,
    ) -> Result<()> {
        let Self {
            backend,
            library,
            name,
            id,
            tile,
            trace,
            ..
        } = *self;
        let images = &handles.images;
        let mut fields = Vec::new();
        if !tile {
            for dim in ["gx", "gy", "gz", "bx", "by", "bz"] {
                fields.push(("int".to_owned(), dim, 2));
            }
        }
        let stream_index = if tile { params.len() } else { fields.len() };
        for (ty, arg) in params {
            let stride = 8 / super::abi::width(ty)?;
            fields.push((host_type(ty), arg, stride));
        }
        let mut decl = fields
            .iter()
            .map(|(t, n, _)| format!("{t} {n}"))
            .collect::<Vec<_>>();
        decl.insert(stream_index, "nint stream".into());
        let decl = decl.join(", ");
        let mut original = fields.iter().map(|(_, n, _)| *n).collect::<Vec<_>>();
        original.insert(stream_index, "stream");
        let portable = backend != Backend::Nvidia;
        let mut original = original.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        if portable {
            for index in images.keys() {
                let arg = format!("v{index}");
                let Some(slot) = original.iter_mut().find(|s| **s == arg) else {
                    anyhow::bail!("missing scalar image parameter {index} for '{name}'");
                };
                *slot = format!("image{index}");
            }
            for index in &handles.conditions {
                let arg = format!("v{index}");
                let Some(slot) = original.iter_mut().find(|s| **s == arg) else {
                    anyhow::bail!("missing condition parameter {index} for '{name}'");
                };
                *slot = format!("condition{index}");
            }
        }
        // Hidden storage is resolved on every replay for the selected
        // device. It does not change the user's raw or captured layout.
        let globals = symbols.hidden(id, backend);
        let mut native_decl = decl.clone();
        for i in globals {
            write!(native_decl, ", nint global{i}")?;
            original.push(format!("global{i}"));
        }
        let original = original.join(", ");
        let invoke = format!("csxx_invoke_{id}");
        let native = if portable || trace {
            format!("csxx_ffi_{id}")
        } else {
            invoke.clone()
        };
        let mut call = if let Some(AclProduct { dtype, left, right }) = aclnn {
            format!(
                "CSharpX.Gpu.AscendMm.Run({original}, CSharpX.Gpu.AscendMm.{dtype}, {left}, {right})"
            )
        } else {
            writeln!(
                out,
                "    [DllImport(\"{library}\", EntryPoint = \"gpu_launch_{name}\")]\n    private static extern int {native}({native_decl});"
            )?;
            format!("{native}({original})")
        };
        if trace {
            // Emit one record per actual execution, including graph replay.
            call = format!("__csxxTraceLaunch(\"{name}\", {call})");
        }
        if !portable {
            if trace {
                writeln!(out, "    private static int {invoke}({decl}) => {call};")?;
            }
            return Ok(());
        }
        let slots = fields.len();
        ensure!(
            slots + globals.len() <= 2048,
            "launch packet for '{name}' including hidden symbols exceeds 16 KiB"
        );
        writeln!(
            out,
            "    private static unsafe int {invoke}({decl}, GpuLaunchHints hints = default)\n    {{\n        int status = GpuGraphs.BeforeLaunch(stream, out bool capture);\n        if (status != 0) return status;"
        )?;
        if !globals.is_empty() {
            writeln!(
                out,
                "        status = Cuda.cudaGetDevice(out int symbolDevice);\n        if (status != 0) return status;"
            )?;
        }
        for &i in globals {
            let token = super::super::globals::Globals::token(i);
            let bytes = symbols.fields[i].bytes;
            writeln!(
                out,
                "        status = GpuSymbols.ResolveOnDevice(new System.IntPtr({token}L), {bytes}UL, symbolDevice, out nint global{i});\n        if (status != 0) return status;"
            )?;
        }
        for index in &handles.conditions {
            writeln!(
                out,
                "        status = GpuGraphs.BindCondition(v{index}, stream, capture, out ulong condition{index});\n        if (status != 0) return status;"
            )?;
        }
        if images.is_empty() {
            writeln!(out, "        if (!capture) return {call};")?;
        } else {
            // Captured packets retain the public ID. A replay goes through
            // this same wrapper, rechecking lifetime before it reads memory.
            for index in images.keys() {
                writeln!(out, "        ulong image{index} = 0UL;")?;
            }
            writeln!(out, "        try\n        {{")?;
            for (index, image) in images {
                writeln!(
                    out,
                    "            status = GpuImages.Bind(v{index}, {}, {}, {}, {}, out image{index});\n            if (status != 0) return status;",
                    image.surface, image.rank, image.layered, image.kind
                )?;
            }
            writeln!(
                out,
                "            if (!capture) return {call};\n        }}\n        finally\n        {{"
            )?;
            for (index, image) in images.iter().rev() {
                writeln!(
                    out,
                    "            if (image{index} != 0UL) GpuImages.Unbind(v{index}, {});",
                    image.surface
                )?;
            }
            writeln!(out, "        }}")?;
        }
        if !tile {
            writeln!(
                out,
                "        if (gx <= 0 || gy <= 0 || gz <= 0 || bx <= 0 || by <= 0 || bz <= 0 || gx > 65535 / gy / gz || bz > 64 || bx > 1024 / by / bz) return 9;"
            )?;
        }
        if self.grid {
            if let Some(max) = self.grid_limit {
                writeln!(
                    out,
                    "        if (bx * by * bz > {max}) return Cuda.cudaErrorInvalidConfiguration;"
                )?;
                writeln!(
                    out,
                    "        if (gx * gy * gz > {max} / bx / by / bz) return Cuda.cudaErrorCooperativeLaunchTooLarge;"
                )?;
            } else {
                writeln!(
                    out,
                    "        if (gx != 1 || gy != 1 || gz != 1) return Cuda.cudaErrorCooperativeLaunchTooLarge;"
                )?;
            }
            writeln!(out, "        hints.Cooperative = 1;")?;
        }
        writeln!(out, "        long* packet = stackalloc long[{slots}];")?;
        for (i, (t, n, stride)) in fields.iter().enumerate() {
            if *stride != 1 {
                writeln!(out, "        packet[{i}] = 0L;")?;
            }
            writeln!(out, "        (({t}*)packet)[{}] = {n};", i * stride)?;
        }
        writeln!(
            out,
            "        return GpuGraphs.Record(stream, {}, (nint)packet, {}, hints);\n    }}",
            self.handle(),
            slots * 8
        )?;
        Ok(())
    }
}
