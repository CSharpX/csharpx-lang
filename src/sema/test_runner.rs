//! Compile a separate native test entry point. The application's Main never runs.
use super::*;
use crate::hir::Builtin;
use std::path::PathBuf;

fn report(label: String) -> Stmt {
    Stmt::Expr(Expr {
        ty: Void,
        kind: E::Builtin(
            Builtin::Print {
                newline: true,
                stderr: false,
            },
            vec![Expr {
                ty: Type::String,
                kind: E::String(label),
            }],
        ),
    })
}

pub(super) fn harness(defs: &[Definition], root_files: &[PathBuf]) -> Result<Function> {
    let mut body = vec![Stmt::Expr(store(0, constant(Int, 0)))];
    for (index, def) in defs.iter().enumerate() {
        let m = &def.method;
        if !root_files.contains(&m.loc.file)
            || !m.name.starts_with("Test")
            || m.name.contains('<')
            || m.external
            || m.instance
            || def.class.contains('<')
            || !m.access.visible()
        {
            continue;
        }
        ensure!(
            m.ret == Bool && m.params.is_empty(),
            "{}: error CSXX2013: '{}' must be a parameterless static bool test",
            m.loc,
            m.name
        );
        let name = format!("{}.{}", def.class, m.name);
        let call = Expr {
            ty: Bool,
            kind: E::Call(index, vec![]),
        };
        body.push(Stmt::If(
            call,
            Box::new(report(format!("PASS {name}"))),
            Some(Box::new(Stmt::Block(vec![
                report(format!("FAIL {name}")),
                Stmt::Expr(store(0, constant(Int, 1))),
            ]))),
        ));
    }
    ensure!(
        body.len() > 1,
        "error CSXX2013: no tests found. Define a public static bool TestName() method."
    );
    body.push(Stmt::Return(Some(local(0, Int))));
    Ok(Function {
        source: None,
        external: None,
        ffi: None,
        linker_section: None,
        separate_frame: false,
        ret: Int,
        param_count: 0,
        locals: vec![Int],
        local_names: vec![],
        body: Stmt::Block(body),
    })
}
