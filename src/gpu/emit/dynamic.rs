//! Emit raw launch metadata from the same scalar ABI as the typed bindings.
//! void** contains addresses of *device* values. Narrow integers widen only
//! after we load them, and bool occupies one byte in the parameter buffer.
use super::{Backend, Entry, host_type, widen_integer};
use crate::hir::Type;
use anyhow::{Result, bail};
use std::fmt::Write;

#[derive(Default)]
pub(super) struct Table {
    lookup: String,
    layout: String,
    calls: String,
}

impl Table {
    pub(super) fn add(
        &mut self,
        out: &mut String,
        backend: Backend,
        library: &str,
        name: &str,
        id: usize,
        entry: &Entry,
    ) -> Result<()> {
        let handle = format!("new IntPtr({})", id + 1);
        let get = if backend == Backend::Nvidia {
            writeln!(
                out,
                "    [DllImport(\"{library}\", EntryPoint = \"gpu_symbol_{name}\")]\n    private static extern nint csxx_symbol_{id}();"
            )?;
            format!("csxx_symbol_{id}()")
        } else {
            handle.clone()
        };
        writeln!(self.lookup, "        if (name == \"{name}\") return {get};")?;
        if backend == Backend::Nvidia {
            return Ok(());
        }

        let mut sizes = String::new();
        let mut args = String::new();
        for (i, p) in entry.params.iter().enumerate() {
            let width = match &p.ty {
                Type::Bool | Type::Byte | Type::SByte => '1',
                Type::Half | Type::BFloat16 | Type::Short | Type::UShort => '2',
                Type::Float | Type::Int | Type::UInt => '4',
                Type::Pointer(_) | Type::Long | Type::ULong | Type::Double => '8',
                t => bail!("unsupported raw GPU parameter '{t}'"),
            };
            sizes.push(width);
            let read = format!("(*({}*)(argv[{i}]))", host_type(&p.ty));
            if p.ty == Type::Bool {
                write!(args, ", {read} ? 1 : 0")?;
            } else if widen_integer(&p.ty) {
                write!(args, ", (int){read}")?;
            } else {
                write!(args, ", {read}")?;
            }
        }
        writeln!(
            self.layout,
            "        if (func == {handle}) {{ name = \"{name}\"; return \"{sizes}\"; }}"
        )?;
        writeln!(
            self.calls,
            "        if (func == {handle}) return csxx_invoke_{id}((int)grid.x, (int)grid.y, (int)grid.z, (int)block.x, (int)block.y, (int)block.z, stream{args});"
        )?;
        Ok(())
    }

    pub(super) fn finish(self, out: &mut String, backend: Backend) -> Result<()> {
        writeln!(
            out,
            "    internal static nint __csxxKernel(string name)\n    {{\n{}        return IntPtr.Zero;\n    }}",
            self.lookup
        )?;
        if backend != Backend::Nvidia {
            writeln!(
                out,
                "    internal static string __csxxLayout(nint func, out string name)\n    {{\n{}        name = null;\n        return null;\n    }}",
                self.layout
            )?;
            writeln!(
                out,
                "    internal static unsafe int __csxxLaunch(nint func, dim3 grid, dim3 block, nint* argv, nint stream)\n    {{\n{}        return Cuda.cudaErrorInvalidDeviceFunction;\n    }}",
                self.calls
            )?;
        }
        Ok(())
    }
}
