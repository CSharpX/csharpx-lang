//! CPU graph commands store the same flattened, widened arguments as the
//! compiled launchers. Each scalar has an aligned 8-byte slot. Only its own
//! representation is loaded. A launch stream is supplied at replay time.
use super::{Backend, Type, host_type};
use anyhow::{Result, ensure};
use std::fmt::Write;

pub(super) struct Replay {
    cases: String,
    trace: bool,
}

impl Replay {
    pub fn new(trace: bool) -> Self {
        Self {
            cases: String::new(),
            trace,
        }
    }

    pub fn call(&self, name: &str, invocation: String) -> String {
        if self.trace {
            format!("__csxxTraceLaunch(\"{name}\", {invocation})")
        } else {
            invocation
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn binding(
        &mut self,
        out: &mut String,
        backend: Backend,
        library: &str,
        name: &str,
        id: usize,
        tile: bool,
        params: &[(Type, String)],
    ) -> Result<()> {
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
        let invoke = format!("csxx_invoke_{id}");
        let entry = if backend == Backend::Cpu {
            format!("csxx_native_{id}")
        } else {
            invoke.clone()
        };
        let mut original = fields.iter().map(|(_, n, _)| *n).collect::<Vec<_>>();
        original.insert(stream_index, "stream");
        let native = if self.trace {
            format!("csxx_ffi_{id}")
        } else {
            entry.clone()
        };
        writeln!(
            out,
            "    [DllImport(\"{library}\", EntryPoint = \"gpu_launch_{name}\")]\n    private static extern int {native}({decl});"
        )?;
        if self.trace {
            // Instrument the invocation, not CPU packet capture. A replay
            // emits one record per executed node, using the same wrapper.
            let call = self.call(name, format!("{native}({})", original.join(", ")));
            writeln!(out, "    private static int {entry}({decl}) => {call};")?;
        }
        if backend != Backend::Cpu {
            return Ok(());
        }
        let slots = fields.len();
        ensure!(
            slots <= 2048,
            "CPU launch packet for '{name}' exceeds 16 KiB"
        );
        writeln!(
            out,
            "    private static unsafe int {invoke}({decl})\n    {{\n        if (!GpuGraphs.Capturing(stream)) return {entry}({});",
            original.join(", ")
        )?;
        if !tile {
            writeln!(
                out,
                "        if (gx <= 0 || gy <= 0 || gz <= 0 || bx <= 0 || by <= 0 || bz <= 0 || gx > 65535 / gy / gz || bz > 64 || bx > 1024 / by / bz) return 9;"
            )?;
        }
        writeln!(out, "        long* packet = stackalloc long[{slots}];")?;
        let mut replay = Vec::with_capacity(slots + 1);
        for (i, (t, n, stride)) in fields.iter().enumerate() {
            if *stride != 1 {
                writeln!(out, "        packet[{i}] = 0L;")?;
            }
            writeln!(out, "        (({t}*)packet)[{}] = {n};", i * stride)?;
            replay.push(format!("(({t}*)data)[{}]", i * stride));
        }
        replay.insert(stream_index, "stream".to_owned());
        writeln!(
            out,
            "        return GpuGraphs.Record(stream, {id}, (nint)packet, {});\n    }}",
            slots * 8
        )?;
        writeln!(
            self.cases,
            "        if (tag == {id} && bytes == {}UL) return {entry}({});",
            slots * 8,
            replay.join(", ")
        )?;
        Ok(())
    }

    pub fn finish(self, out: &mut String) -> Result<()> {
        if !self.cases.is_empty() {
            writeln!(
                out,
                "    internal static unsafe int __csxxReplay(int tag, nint data, ulong bytes, nint stream)\n    {{\n{}        return Cuda.cudaErrorInvalidValue;\n    }}",
                self.cases
            )?;
        }
        Ok(())
    }
}
