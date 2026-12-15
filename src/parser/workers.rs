//! Recognize only the expression lambda that can use a static worker entry.
use super::*;

fn literal(expr: &Expr) -> bool {
    use ExprKind as E;
    match &expr.kind {
        E::Integer(_) | E::Float(_) | E::Bool(_) | E::String(_) | E::Null => true,
        E::Unary(op, arg) if matches!(op.as_str(), "-" | "+") => {
            matches!(arg.kind, E::Integer(_) | E::Float(_))
        }
        _ => false,
    }
}

impl Reader<'_> {
    pub(super) fn worker_lambda(&self, function: Node, args: Node) -> Result<Option<ExprKind>> {
        let [_, argument, _] = parts(args)[..] else {
            return Ok(None);
        };
        let [lambda] = parts(argument)[..] else {
            return Ok(None);
        };
        if lambda.kind() != "lambda_expression" {
            return Ok(None);
        }
        let name = self.callee(function)?;
        if !matches!(
            name.as_str(),
            "Task.Run" | "System.Threading.Tasks.Task.Run"
        ) {
            return Err(self.unsupported(lambda));
        }
        let (params, body) = match parts(lambda)[..] {
            [params, _, body] => (params, body),
            [modifier, params, _, body]
                if modifier.kind() == "modifier" && self.text(modifier) == "static" =>
            {
                (params, body)
            }
            _ => return Err(self.unsupported(lambda)),
        };
        if params.kind() != "parameter_list" || parts(params).len() != 2 || body.kind() == "block" {
            return Err(self.unsupported(lambda));
        }
        let mut target = self.expr(body)?;
        // Literals can be copied into an argument packet. Evaluating a local,
        // property or another call here would change when the lambda runs.
        if let ExprKind::Call(_, inputs) = &target.kind {
            if let Some(input) = inputs.iter().find(|arg| !literal(arg)) {
                bail!(
                    "{}: error CSXX1002: Task.Run lambda arguments must be literals",
                    input.loc
                );
            }
        } else if !literal(&target) || matches!(target.kind, ExprKind::Null) {
            return Err(self.unsupported(lambda));
        }
        target.qualifier = Some(Qualifier::TaskLambda);
        Ok(Some(ExprKind::Call(name, vec![target])))
    }
}
