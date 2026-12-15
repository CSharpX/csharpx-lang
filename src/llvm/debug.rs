//! DWARF line tables, with a compile unit per source file.
use super::{Function, escape};
use std::collections::HashMap;
use std::fmt::{Display, Write};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct DebugInfo {
    nodes: String,
    next: usize,
    files: HashMap<PathBuf, (usize, usize)>,
    units: Vec<String>,
    scope: Option<usize>,
}

impl DebugInfo {
    fn node(&mut self, value: impl Display) -> usize {
        let id = self.next;
        self.next += 1;
        writeln!(self.nodes, "!{id} = {value}").unwrap();
        id
    }

    fn file(&mut self, path: &Path) -> (usize, usize) {
        if let Some(&ids) = self.files.get(path) {
            return ids;
        }
        let name = escape(path.file_name().unwrap().as_encoded_bytes());
        let dir = escape(path.parent().unwrap().as_os_str().as_encoded_bytes());
        let file = self.node(format_args!(
            r#"!DIFile(filename: "{name}", directory: "{dir}")"#
        ));
        // DWARF 4 has no CSharpX language code. Use the C ABI fallback.
        let unit = self.node(format_args!(
            r#"distinct !DICompileUnit(language: DW_LANG_C, file: !{file}, producer: "CSharpX", isOptimized: false, runtimeVersion: 0, emissionKind: LineTablesOnly)"#
        ));
        self.units.push(format!("!{unit}"));
        self.files.insert(path.into(), (file, unit));
        (file, unit)
    }

    pub(super) fn function(&mut self, id: usize, function: &Function) -> String {
        let Some((name, loc)) = &function.source else {
            self.scope = None; // synthetic test harness
            return String::new();
        };
        let (file, unit) = self.file(&loc.file);
        let line = loc.line;
        let name = escape(name.as_bytes());
        let scope = self.node(format_args!(
            r#"distinct !DISubprogram(name: "{name}", linkageName: "csxx.{id}", scope: !{file}, file: !{file}, line: {line}, type: !DISubroutineType(types: !{{}}), scopeLine: {line}, spFlags: DISPFlagLocalToUnit | DISPFlagDefinition, unit: !{unit})"#
        ));
        self.scope = Some(scope);
        format!(" !dbg !{scope}")
    }

    pub(super) fn location(&mut self, line: usize) -> Option<usize> {
        let scope = self.scope?;
        Some(self.node(format_args!("!DILocation(line: {line}, scope: !{scope})")))
    }

    pub(super) fn finish(mut self) -> String {
        if self.units.is_empty() {
            return String::new();
        }
        let dwarf = self.node(r#"!{i32 7, !"Dwarf Version", i32 4}"#);
        let version = self.node(r#"!{i32 2, !"Debug Info Version", i32 3}"#);
        writeln!(self.nodes, "!llvm.dbg.cu = !{{{}}}", self.units.join(", ")).unwrap();
        writeln!(self.nodes, "!llvm.module.flags = !{{!{dwarf}, !{version}}}").unwrap();
        self.nodes
    }
}
