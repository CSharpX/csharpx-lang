//! Specialize explicitly typed methods, structs and classes before checking.
use crate::{
    ast::{Class, File, Loc, Method, Struct, Type},
    sema,
};
use anyhow::{Result, anyhow, bail, ensure};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem,
};

mod rewrite;
#[cfg(test)]
mod tests;
use rewrite::Rewrite;

enum Declaration {
    Method { class: usize, method: Box<Method> },
    Struct(Struct),
    Class(Class),
}

struct Template {
    file: usize,
    declaration: Declaration,
}

impl Template {
    fn signature(&self) -> (&Loc, &str, &[String]) {
        match &self.declaration {
            Declaration::Struct(s) => (&s.loc, &s.name, &s.type_params),
            Declaration::Class(c) => (&c.loc, &c.name, &c.type_params),
            Declaration::Method { method: m, .. } => (&m.loc, &m.name, &m.type_params),
        }
    }
}

#[derive(Default)]
struct Expansion {
    templates: Vec<Template>,
    methods: HashMap<String, usize>,
    type_templates: HashMap<String, usize>,
    classes: HashSet<String>,
    static_classes: HashSet<String>,
    // Concrete type names and their type argument nesting depth.
    depths: HashMap<String, usize>,
    instances: HashMap<(usize, Vec<Type>), String>,
    pending: VecDeque<(usize, Vec<Type>, String)>,
}

pub fn expand(files: &mut [File]) -> Result<()> {
    let mut expansion = Expansion::collect(files)?;
    for file in files.iter_mut() {
        let mut global = Rewrite::new(&mut expansion, "", &[], &[]);
        for s in &mut file.structs {
            global.fields(s)?;
        }
        for stmt in &mut file.top_level {
            global.stmt(stmt)?;
        }
        for class in &mut file.classes {
            Rewrite::new(&mut expansion, &class.name, &[], &[]).members(
                &mut class.interfaces,
                &mut class.fields,
                &mut class.methods,
            )?;
        }
    }
    if expansion.templates.is_empty() {
        return Ok(());
    }
    expansion.emit(files)?;
    expansion.validate(files.to_vec())
}

fn simple_name(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(_, last)| last)
}

impl Expansion {
    // Collect declarations from every file first so forward references and
    // cross-project references follow the same rules.
    fn collect(files: &mut [File]) -> Result<Self> {
        let mut this = Self::default();
        let mut declared = HashSet::new();
        for (i, file) in files.iter_mut().enumerate() {
            for s in mem::take(&mut file.structs) {
                ensure!(
                    declared.insert(s.name.clone())
                        && !matches!(s.name.as_str(), "System" | "Console" | "var"),
                    "{}: error CSXX2002: conflicting type '{}'",
                    s.loc,
                    s.name
                );
                if s.type_params.is_empty() {
                    this.depths.insert(s.name.clone(), 0);
                    file.structs.push(s);
                    continue;
                }
                for (loc, _, name) in &s.fields {
                    ensure!(
                        !s.type_params.contains(name),
                        "{loc}: error CSXX2002: conflicting field '{name}'"
                    );
                }
                this.type_templates
                    .insert(s.name.clone(), this.templates.len());
                this.templates.push(Template {
                    file: i,
                    declaration: Declaration::Struct(s),
                });
            }
            for class in mem::take(&mut file.classes) {
                ensure!(
                    declared.insert(class.name.clone()),
                    "{}: error CSXX2002: conflicting type '{}'",
                    class.loc,
                    class.name
                );
                ensure!(
                    !matches!(class.name.as_str(), "System" | "Console" | "var"),
                    "{}: error CSXX2002: conflicting type '{}'",
                    class.loc,
                    class.name
                );
                if !class.type_params.is_empty() {
                    ensure!(
                        !class.static_class
                            && class
                                .methods
                                .iter()
                                .all(|m| m.type_params.is_empty() && !m.external),
                        "{}: error CSXX2014: generic classes require non-generic methods and cannot be static or contain extern methods",
                        class.loc
                    );
                    for method in &class.methods {
                        ensure!(
                            !class.type_params.contains(&method.name),
                            "{}: error CSXX2002: conflicting method '{}'",
                            method.loc,
                            method.name
                        );
                    }
                    for field in &class.fields {
                        ensure!(
                            !class.type_params.contains(&field.name),
                            "{}: error CSXX2002: conflicting field '{}'",
                            field.loc,
                            field.name
                        );
                    }
                    this.type_templates
                        .insert(class.name.clone(), this.templates.len());
                    this.templates.push(Template {
                        file: i,
                        declaration: Declaration::Class(class),
                    });
                    continue;
                }
                if class.static_class {
                    this.static_classes.insert(class.name.clone());
                } else {
                    this.depths.insert(class.name.clone(), 0);
                    this.classes.insert(class.name.clone());
                }
                let j = file.classes.len();
                file.classes.push(class);
                let class = &mut file.classes[j];
                if class.methods.iter().all(|m| m.type_params.is_empty()) {
                    continue;
                }
                // A generic method still owns its whole name. Ordinary
                // methods sharing a name are checked by parameter signature.
                let mut names = HashMap::new();
                for method in mem::take(&mut class.methods) {
                    let name = &method.name;
                    ensure!(
                        (names
                            .insert(name.clone(), method.type_params.is_empty())
                            .is_none_or(|ordinary| ordinary && method.type_params.is_empty()))
                            && name != simple_name(&class.name),
                        "{}: error CSXX2002: conflicting method '{name}'",
                        method.loc
                    );
                    if method.type_params.is_empty() {
                        class.methods.push(method);
                        continue;
                    }
                    ensure!(
                        !method.instance,
                        "{}: error CSXX2014: generic instance methods are unsupported",
                        method.loc
                    );
                    this.methods
                        .insert(format!("{}.{name}", class.name), this.templates.len());
                    this.templates.push(Template {
                        file: i,
                        declaration: Declaration::Method {
                            class: j,
                            method: Box::new(method),
                        },
                    });
                }
            }
        }
        for template in &this.templates {
            let (loc, name, params) = template.signature();
            let mut seen = HashSet::new();
            for p in params {
                ensure!(
                    seen.insert(p) && p != "var" && p != simple_name(name),
                    "{loc}: error CSXX2014: duplicate or unsupported type parameter '{p}'"
                );
            }
        }
        Ok(this)
    }

    // Record a signature before visiting its body. Direct and mutual recursion
    // then reuse the same instance, without a recursive walk of declarations.
    fn request(&mut self, id: usize, types: Vec<Type>, loc: &Loc) -> Result<String> {
        let key = (id, types);
        if let Some(name) = self.instances.get(&key) {
            return Ok(name.clone());
        }
        let template = &self.templates[id];
        let (_, base, params) = template.signature();
        ensure!(
            params.len() == key.1.len(),
            "{loc}: error CSXX2014: '{base}' expects {} type arguments",
            params.len()
        );
        // Nested types can grow even if the number of templates is small.
        // Bound depth (Box<T>), spelling size (Pair<T,T>) and permutations.
        ensure!(
            self.instances.len() < 4096,
            "{loc}: error CSXX2014: generic specialization limit exceeded"
        );
        let mut depth = 1;
        let mut name = format!("{base}<");
        for (i, ty) in key.1.iter().enumerate() {
            if i > 0 {
                name.push_str(", ");
            }
            match ty {
                Type::Struct(s) | Type::Class(s) => {
                    let nested = self.depths.get(s).ok_or_else(|| {
                        anyhow!("{loc}: error CSXX2014: unknown type argument '{s}'")
                    })?;
                    depth = depth.max(nested + 1);
                    // Distinguish a user-defined @int from the built-in int.
                    if !s.contains('<') {
                        name.push('@');
                    }
                    name.push_str(s);
                }
                Type::Int | Type::Long | Type::Float | Type::Double | Type::Bool | Type::String => {
                    name.push_str(&ty.to_string());
                }
                _ => bail!("{loc}: error CSXX2014: unsupported type argument '{ty}'"),
            }
            ensure!(
                depth <= 64 && name.len() < 4096,
                "{loc}: error CSXX2014: generic type exceeds nesting or size limit"
            );
        }
        name.push('>');
        if !matches!(template.declaration, Declaration::Method { .. }) {
            self.depths.insert(name.clone(), depth);
        }
        if matches!(template.declaration, Declaration::Class(_)) {
            self.classes.insert(name.clone());
        }
        self.pending.push_back((id, key.1.clone(), name.clone()));
        self.instances.insert(key, name.clone());
        Ok(name)
    }

    fn emit(&mut self, files: &mut [File]) -> Result<()> {
        while let Some((id, types, name)) = self.pending.pop_front() {
            let t = &self.templates[id];
            let file = &mut files[t.file];
            match &t.declaration {
                Declaration::Struct(s) => {
                    let mut s = s.clone();
                    s.name = name;
                    let params = mem::take(&mut s.type_params);
                    Rewrite::new(self, "", &params, &types).fields(&mut s)?;
                    file.structs.push(s);
                }
                Declaration::Class(c) => {
                    let mut class = c.clone();
                    class.name = name;
                    let params = mem::take(&mut class.type_params);
                    Rewrite::new(self, &class.name, &params, &types).members(
                        &mut class.interfaces,
                        &mut class.fields,
                        &mut class.methods,
                    )?;
                    file.classes.push(class);
                }
                Declaration::Method { class, method } => {
                    let class = &mut file.classes[*class];
                    let mut method = Method::clone(method);
                    method.name = name;
                    let params = mem::take(&mut method.type_params);
                    Rewrite::new(self, &class.name, &params, &types).method(&mut method)?;
                    class.methods.push(method);
                }
            }
        }
        Ok(())
    }

    // Check every declaration, including unused ones, against distinct opaque
    // value types. They have no members, operators, conversions or null value.
    // These checking-only structs and methods never reach LLVM.
    fn validate(mut self, mut files: Vec<File>) -> Result<()> {
        for id in 0..self.templates.len() {
            let t = &self.templates[id];
            let (loc, _, params) = t.signature();
            let loc = loc.clone();
            let mut types = vec![];
            for param in params {
                let name = format!("<{param}>");
                if self.depths.insert(name.clone(), 0).is_none() {
                    files[t.file].structs.push(Struct {
                        loc: loc.clone(),
                        name: name.clone(),
                        type_params: vec![],
                        fields: vec![],
                    });
                }
                types.push(Type::Struct(name));
            }
            self.request(id, types, &loc)?;
        }
        self.emit(&mut files)?;
        sema::check(files, sema::Mode::Validation)?;
        Ok(())
    }
}
