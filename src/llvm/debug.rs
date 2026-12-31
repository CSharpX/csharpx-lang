//! Full DWARF and Windows CodeView debug metadata with local variable symbols.
use super::{Function, Type, escape};
use std::collections::HashMap;
use std::fmt::{Display, Write};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct DebugInfo {
    nodes: String,
    next: usize,
    files: HashMap<PathBuf, (usize, usize)>,
    types: HashMap<String, usize>,
    units: Vec<String>,
    scope: Option<(usize, usize)>, // (subprogram, file)
    has_locals: bool,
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
        let name = escape(
            path.file_name()
                .map_or(b"unknown.csxx".as_slice(), |n| n.as_encoded_bytes()),
        );
        let dir = escape(
            path.parent()
                .map_or(b".".as_slice(), |p| p.as_os_str().as_encoded_bytes()),
        );
        let file = self.node(format_args!(
            r#"!DIFile(filename: "{name}", directory: "{dir}")"#
        ));
        // DWARF 4 / CodeView uses the C ABI language tag for portable debugger display.
        let unit = self.node(format_args!(
            r#"distinct !DICompileUnit(language: DW_LANG_C, file: !{file}, producer: "CSharpX", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)"#
        ));
        self.units.push(format!("!{unit}"));
        self.files.insert(path.into(), (file, unit));
        (file, unit)
    }

    fn di_type(&mut self, ty: &Type) -> usize {
        let key = match ty {
            Type::Bool => "bool",
            Type::Char => "char",
            Type::SByte => "sbyte",
            Type::Byte => "byte",
            Type::Short => "short",
            Type::UShort => "ushort",
            Type::Int => "int",
            Type::UInt => "uint",
            Type::Long => "long",
            Type::ULong => "ulong",
            Type::Float => "float",
            Type::Half => "System.Half",
            Type::BFloat16 => "CSharpX.BFloat16",
            Type::Double => "double",
            Type::Decimal => "decimal",
            Type::String => "string*",
            Type::Enum(e) => {
                if e.wide {
                    "long"
                } else {
                    "int"
                }
            }
            Type::Struct(name) => {
                let tag = format!("struct:{name}");
                if let Some(&id) = self.types.get(&tag) {
                    return id;
                }
                let escaped = escape(name.as_bytes());
                let id = self.node(format_args!(
                    r#"!DICompositeType(tag: DW_TAG_structure_type, name: "{escaped}", size: 64, flags: DIFlagFwdDecl)"#
                ));
                self.types.insert(tag, id);
                return id;
            }
            _ => "ptr",
        };
        if let Some(&id) = self.types.get(key) {
            return id;
        }
        let id = match key {
            "bool" => self.node(r#"!DIBasicType(name: "bool", size: 8, encoding: DW_ATE_boolean)"#),
            "char" => self.node(r#"!DIBasicType(name: "char", size: 16, encoding: DW_ATE_UTF)"#),
            "sbyte" => {
                self.node(r#"!DIBasicType(name: "sbyte", size: 8, encoding: DW_ATE_signed_char)"#)
            }
            "byte" => {
                self.node(r#"!DIBasicType(name: "byte", size: 8, encoding: DW_ATE_unsigned_char)"#)
            }
            "short" => {
                self.node(r#"!DIBasicType(name: "short", size: 16, encoding: DW_ATE_signed)"#)
            }
            "ushort" => {
                self.node(r#"!DIBasicType(name: "ushort", size: 16, encoding: DW_ATE_unsigned)"#)
            }
            "System.Half" | "CSharpX.BFloat16" => self.node(format!(r#"!DIBasicType(name: "{key}", size: 16, encoding: DW_ATE_float)"#)),
            "decimal" => {
                self.node(r#"!DIBasicType(name: "decimal", size: 128, encoding: DW_ATE_unsigned)"#)
            }
            "int" => self.node(r#"!DIBasicType(name: "int", size: 32, encoding: DW_ATE_signed)"#),
            "uint" => {
                self.node(r#"!DIBasicType(name: "uint", size: 32, encoding: DW_ATE_unsigned)"#)
            }
            "long" => self.node(r#"!DIBasicType(name: "long", size: 64, encoding: DW_ATE_signed)"#),
            "ulong" => {
                self.node(r#"!DIBasicType(name: "ulong", size: 64, encoding: DW_ATE_unsigned)"#)
            }
            "float" => {
                self.node(r#"!DIBasicType(name: "float", size: 32, encoding: DW_ATE_float)"#)
            }
            "double" => {
                self.node(r#"!DIBasicType(name: "double", size: 64, encoding: DW_ATE_float)"#)
            }
            "string*" => self.node(
                r#"!DIDerivedType(tag: DW_TAG_pointer_type, name: "string", baseType: null, size: 64)"#,
            ),
            _ => self.node(r#"!DIDerivedType(tag: DW_TAG_pointer_type, baseType: null, size: 64)"#),
        };
        self.types.insert(key.to_owned(), id);
        id
    }

    pub(super) fn function(&mut self, id: usize, function: &Function) -> String {
        let Some((name, loc)) = &function.source else {
            self.scope = None; // synthetic test harness or dispatcher
            return String::new();
        };
        let (file, unit) = self.file(&loc.file);
        let line = loc.line.max(1);
        let name = escape(name.as_bytes());
        let mut sig = Vec::with_capacity(function.param_count + 1);
        if function.ret == Type::Void {
            sig.push("null".to_owned());
        } else {
            let ret_ty = self.di_type(&function.ret);
            sig.push(format!("!{ret_ty}"));
        }
        for param_ty in &function.locals[..function.param_count] {
            let p_ty = self.di_type(param_ty);
            sig.push(format!("!{p_ty}"));
        }
        let types_node = self.node(format_args!("!{{{}}}", sig.join(", ")));
        let sub_type = self.node(format_args!("!DISubroutineType(types: !{types_node})"));
        let scope = self.node(format_args!(
            r#"distinct !DISubprogram(name: "{name}", linkageName: "csxx.{id}", scope: !{file}, file: !{file}, line: {line}, type: !{sub_type}, scopeLine: {line}, spFlags: DISPFlagLocalToUnit | DISPFlagDefinition, unit: !{unit})"#
        ));
        self.scope = Some((scope, file));
        format!(" !dbg !{scope}")
    }

    pub(super) fn declare_locals(
        &mut self,
        function: &Function,
        suspends: bool,
        code: &mut String,
    ) {
        if suspends {
            return;
        }
        let Some((scope, file)) = self.scope else {
            return;
        };
        for &(slot, ref raw_name, raw_line) in &function.local_names {
            if raw_name.starts_with('#') || slot >= function.locals.len() {
                continue;
            }
            let line = raw_line.max(1);
            let di_ty = self.di_type(&function.locals[slot]);
            let escaped = escape(raw_name.as_bytes());
            let arg = if slot < function.param_count {
                format!("arg: {}, ", slot + 1)
            } else {
                String::new()
            };
            let var = self.node(format_args!(
                r#"!DILocalVariable(name: "{escaped}", {arg}scope: !{scope}, file: !{file}, line: {line}, type: !{di_ty})"#
            ));
            let loc = self.node(format_args!("!DILocation(line: {line}, scope: !{scope})"));
            writeln!(
                code,
                "  call void @llvm.dbg.declare(metadata ptr %slot{slot}, metadata !{var}, metadata !DIExpression()), !dbg !{loc}"
            )
            .unwrap();
            self.has_locals = true;
        }
    }

    pub(super) fn location(&mut self, line: usize) -> Option<usize> {
        let (scope, _) = self.scope?;
        Some(self.node(format_args!(
            "!DILocation(line: {}, scope: !{scope})",
            line.max(1)
        )))
    }

    pub(super) fn finish(mut self, windows_codeview: bool) -> String {
        if self.units.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        if self.has_locals {
            out.push_str("declare void @llvm.dbg.declare(metadata, metadata, metadata) nounwind readnone speculatable willreturn\n");
        }
        let format_flag = if windows_codeview {
            self.node(r#"!{i32 2, !"CodeView", i32 1}"#)
        } else {
            self.node(r#"!{i32 7, !"Dwarf Version", i32 4}"#)
        };
        let version = self.node(r#"!{i32 2, !"Debug Info Version", i32 3}"#);
        writeln!(self.nodes, "!llvm.dbg.cu = !{{{}}}", self.units.join(", ")).unwrap();
        writeln!(
            self.nodes,
            "!llvm.module.flags = !{{!{format_flag}, !{version}}}"
        )
        .unwrap();
        out.push_str(&self.nodes);
        out
    }
}
