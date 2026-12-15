//! Only the chosen arm executes. Retain roots defined before the split, and
//! discard arm-local temporaries before generating its sibling's root frame.
use super::*;

impl Emitter {
    pub(super) fn select_branch(
        &mut self,
        test: &str,
        result: &Type,
        then: impl FnOnce(&mut Self) -> String,
        otherwise: impl FnOnce(&mut Self) -> String,
    ) -> String {
        let yes = self.label("choose.yes");
        let no = self.label("choose.no");
        let end = self.label("choose.end");
        let roots = self.gc.temporaries.len();
        self.branch(test, yes, no);
        self.start(yes);
        let a = then(self);
        let left = self.open.unwrap();
        self.jump(end);
        self.gc.temporaries.truncate(roots);
        self.start(no);
        let b = otherwise(self);
        let right = self.open.unwrap();
        self.jump(end);
        self.gc.temporaries.truncate(roots);
        self.start(end);
        if *result == Type::Void {
            return String::new();
        }
        self.value(format_args!(
            "phi {} [ {a}, %{left} ], [ {b}, %{right} ]",
            ty(result)
        ))
    }
}
