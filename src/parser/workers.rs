//! Keep the body intact through namespace binding. Only the standard
//! Task.Run can opt into async worker conversion.
use super::*;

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
            return Ok(None);
        }
        let mut tokens = parts(lambda);
        let Some(index) = tokens
            .iter()
            .position(|n| n.kind() == "modifier" && self.text(*n) == "async")
        else {
            return Ok(None);
        };
        tokens.remove(index);
        let target = Expr {
            loc: self.loc(lambda),
            label: None,
            kind: self.lambda_parts(lambda, &tokens)?,
            qualifier: Some(Qualifier::TaskLambda),
        };
        Ok(Some(ExprKind::Call(name, vec![target])))
    }
}
