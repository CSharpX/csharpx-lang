//! Build a private formatter on first use. Enum storage and comparisons stay
//! native integers, without an object allocation or a runtime type registry.
use super::*;
use crate::ast::EnumType;

impl Emitter {
    pub(super) fn enum_text(&mut self, def: &EnumType, value: &str) -> String {
        let scalar = ty(&def.underlying());
        let id = if let Some(id) = self.enum_text_helpers.get(&def.name) {
            *id
        } else {
            let id = self.enum_text_helpers.len();
            self.enum_text_helpers.insert(def.name.clone(), id);
            self.enum_formatter(id, def, &scalar);
            id
        };
        self.value(format_args!("call ptr @csxx.enum.{id}({scalar} {value})"))
    }

    fn enum_formatter(&mut self, id: usize, def: &EnumType, t: &str) {
        // C# flag formatting considers larger unsigned masks first. Preserve
        // the first declaration for aliases so the switch has unique labels.
        let mut members = def.members.iter().collect::<Vec<_>>();
        members.sort_by_key(|(_, value)| std::cmp::Reverse(*value as u64));
        members.dedup_by_key(|(_, value)| *value);
        let mut targets = String::new();
        let mut returns = String::new();
        let mut masks = vec![];
        for (i, (name, n)) in members.into_iter().enumerate() {
            let text = self.literal(name);
            writeln!(targets, "    {t} {n}, label %name{i}").unwrap();
            writeln!(returns, "name{i}:\n  ret ptr {text}").unwrap();
            if def.flags && *n != 0 {
                masks.push(format!("{{ {t}, ptr }} {{ {t} {n}, ptr {text} }}"));
            }
        }
        let flags = if masks.is_empty() {
            String::new()
        } else {
            let count = masks.len();
            let comma = self.literal(", ");
            writeln!(
                self.globals,
                "@.masks.{id} = private constant [{count} x {{ {t}, ptr }}] [{}]",
                masks.join(", ")
            )
            .unwrap();
            // Runtime text operations can request a collection but never run
            // one internally. Here only immutable names and temporary strings
            // are live. The caller's regular loop poll runs after the call.
            format!(
                r#"  br label %loop
loop:
  %i = phi i32 [0, %other], [%next, %step]
  %tail = phi ptr [null, %other], [%out, %step]
  %bits = phi {t} [%value, %other], [%remaining, %step]
  %entryptr = getelementptr {{ {t}, ptr }}, ptr @.masks.{id}, i32 %i
  %mask = load {t}, ptr %entryptr
  %test = and {t} %bits, %mask
  %fits = icmp eq {t} %test, %mask
  br i1 %fits, label %add, label %step
add:
  %keyptr = getelementptr {{ {t}, ptr }}, ptr %entryptr, i32 0, i32 1
  %key = load ptr, ptr %keyptr
  %cleared = xor {t} %bits, %mask
  %first = icmp eq ptr %tail, null
  br i1 %first, label %step, label %join
join:
  %suffix = call ptr @csxx_concat(ptr {comma}, ptr %tail)
  %combined = call ptr @csxx_concat(ptr %key, ptr %suffix)
  br label %step
step:
  %out = phi ptr [%tail, %loop], [%key, %add], [%combined, %join]
  %remaining = phi {t} [%bits, %loop], [%cleared, %add], [%cleared, %join]
  %next = add i32 %i, 1
  %done = icmp eq i32 %next, {count}
  br i1 %done, label %finish, label %loop
finish:
  %known = icmp eq {t} %remaining, 0
  %nonzero = icmp ne {t} %value, 0
  %complete = and i1 %known, %nonzero
  br i1 %complete, label %matched, label %number
matched:
  ret ptr %out
number:
"#
            )
        };
        let base = def.underlying();
        let numeric = match base {
            Type::Long => "  %text = call ptr @csxx_from_i64(i64 %value)".to_owned(),
            Type::ULong => {
                "  %text = call ptr @csxx_format_integer(i64 %value, i32 -64, ptr null)".to_owned()
            }
            _ => {
                let extend = if base.unsigned() { "zext" } else { "sext" };
                format!(
                    "  %wide = {extend} {t} %value to i64\n  %text = call ptr @csxx_from_i64(i64 %wide)"
                )
            }
        };
        writeln!(self.globals, "define internal ptr @csxx.enum.{id}({t} %value) {{\nentry:\n  switch {t} %value, label %other [\n{targets}  ]\n{returns}other:\n{flags}{numeric}\n  ret ptr %text\n}}").unwrap();
    }
}
