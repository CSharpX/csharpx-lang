//! C# reduced extension calls. Receivers are bound once, then supplied
//! as argument zero to the ordinary static method and generic inference path.
use super::*;

// Once a group has applicable methods, ambiguity or a failed storage
// check must not start a new search in a more distant namespace.
#[derive(Debug)]
pub(super) struct ResolvedGroupError(pub(super) String);

impl std::fmt::Display for ResolvedGroupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ResolvedGroupError {}

fn terminal(err: &anyhow::Error) -> bool {
    err.is::<ResolvedGroupError>() || err.is::<crate::generics::Required>()
}

impl Checker<'_> {
    pub(super) fn invoke_with_extensions(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
        explicit: Option<&[Type]>,
        groups: &[Vec<String>],
    ) -> Result<Expr> {
        // Binding can introduce temporaries, out parameters and stackalloc
        // sites. Never retain these from an inapplicable overload group.
        let mut trial = self.clone();
        let ordinary = match trial.invoke(loc, receiver.clone(), name, args, false, explicit) {
            Ok(call) => {
                *self = trial;
                return Ok(call);
            }
            Err(err) if terminal(&err) => return Err(err),
            Err(err) => err,
        };
        let mut all = Vec::with_capacity(args.len() + 1);
        all.push(ast::Expr {
            loc: loc.clone(),
            label: None,
            qualifier: None,
            kind: A::Name("#receiver".into()),
        });
        all.extend_from_slice(args);
        let mut first_error = None;
        for owners in groups {
            let mut trial = self.clone();
            match trial.method_call(
                loc,
                ("", name),
                Receiver::Extension(owners, &receiver),
                &all,
                explicit,
            ) {
                Ok(call) => {
                    *self = trial;
                    return Ok(call);
                }
                Err(err) if terminal(&err) => return Err(err),
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
        Err(first_error.unwrap_or(ordinary))
    }
}
