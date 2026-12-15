use anyhow::{Context, Result, bail, ensure};
use roxmltree::{Document, Node};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

const SDK: &str = "CSharpX.Sdk";
const PROGRAM: &str = "using System;\n\nConsole.WriteLine(\"Hello, CSharpX!\");\n";

#[derive(Debug)]
pub struct Project {
    pub name: String,
    pub directory: PathBuf,
    pub files: Vec<PathBuf>,
}

impl Project {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let path = std::path::absolute(path.unwrap_or(Path::new(".")))?;
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("cannot inspect {}", path.display()))?;
        let input = if meta.is_dir() {
            let projects = find_files(&path, "csxxproj", false)?;
            match projects.as_slice() {
                [] => bail!("no .csxxproj found in {}", path.display()),
                [project] => project.clone(),
                _ => bail!(
                    "multiple projects in {}, specify a .csxxproj file",
                    path.display()
                ),
            }
        } else {
            ensure!(meta.is_file(), "{} is not a regular file", path.display());
            path
        };
        let directory = input
            .parent()
            .context("missing project directory")?
            .to_owned();
        let (name, files) = match input.extension().and_then(|ext| ext.to_str()) {
            Some("csxx") => (default_name(&input)?, vec![input]),
            Some("csxxproj") => {
                let xml = fs::read_to_string(&input)
                    .with_context(|| format!("cannot read {}", input.display()))?;
                let name = parse_project(&input, &xml)?;
                let files = find_files(&directory, "csxx", true)?;
                ensure!(
                    !files.is_empty(),
                    "{}: no .csxx sources found",
                    input.display()
                );
                (name, files)
            }
            _ => bail!("{}: expected a .csxx or .csxxproj file", input.display()),
        };
        Ok(Self {
            name,
            directory,
            files,
        })
    }

    pub fn create(path: &Path) -> Result<()> {
        let directory = std::path::absolute(path)?;
        let name = directory
            .file_name()
            .and_then(|s| s.to_str())
            .with_context(|| format!("invalid project directory {}", directory.display()))?;
        ensure!(safe_name(name), "invalid project name '{name}'");
        ensure!(
            !directory.is_symlink(),
            "{} is a symlink",
            directory.display()
        );
        fs::create_dir_all(&directory)
            .with_context(|| format!("cannot create {}", directory.display()))?;
        ensure!(
            find_files(&directory, "csxxproj", false)?.is_empty(),
            "{} already contains a .csxxproj file",
            directory.display()
        );

        let project = directory.join(format!("{name}.csxxproj"));
        let program = directory.join("Program.csxx");
        let xml = format!(
            r#"<Project Sdk="{SDK}">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <LangVersion>14.0</LangVersion>
    <AssemblyName>{name}</AssemblyName>
  </PropertyGroup>
</Project>
"#
        );
        // Use exclusive creation even after discovery: a file may appear in between.
        write_new(&project, &xml)?;
        if let Err(error) = write_new(&program, PROGRAM) {
            let _ = fs::remove_file(&project);
            return Err(error);
        }
        Ok(())
    }
}

fn write_new(path: &Path, text: &str) -> Result<()> {
    let mut file =
        File::create_new(path).with_context(|| format!("cannot create {}", path.display()))?;
    if let Err(error) = file.write_all(text.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error).with_context(|| format!("cannot write {}", path.display()));
    }
    Ok(())
}

fn find_files(root: &Path, extension: &str, recursive: bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let context = || format!("cannot list {}", dir.display());
        for entry in fs::read_dir(&dir).with_context(context)? {
            let entry = entry.with_context(context)?;
            let kind = entry
                .file_type()
                .with_context(|| format!("cannot inspect {}", entry.path().display()))?;
            // DirEntry::file_type never follows symlinks.
            if kind.is_dir() && recursive {
                let name = entry.file_name();
                if name != "bin" && name != "obj" && !name.as_encoded_bytes().starts_with(b".") {
                    pending.push(entry.path());
                }
            } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == extension)
            {
                files.push(entry.path());
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn default_name(path: &Path) -> Result<String> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|name| safe_name(name))
        .map(str::to_owned)
        .with_context(|| format!("{}: invalid output name", path.display()))
}

fn safe_name(name: &str) -> bool {
    // Keep output within one path component and safe to embed in template XML.
    name.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        && !name.ends_with(['.', ' '])
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
}

fn parse_project(path: &Path, xml: &str) -> Result<String> {
    let doc = Document::parse(xml)
        .map_err(|error| anyhow::anyhow!("{}:{}: {error}", path.display(), error.pos()))?;
    let location = |offset| format!("{}:{}", path.display(), doc.text_pos_at(offset));
    let root = doc.root_element();
    let mut seen = HashSet::new();
    let mut name = None;
    for node in doc.descendants().skip(1) {
        if node.is_comment() {
            continue;
        }
        let at = location(node.range().start);
        let parent = node.parent_element().map(|p| p.tag_name().name());
        if node.is_text() {
            ensure!(
                node.text().unwrap_or_default().trim().is_empty()
                    || matches!(parent, Some("OutputType" | "LangVersion" | "AssemblyName")),
                "{at}: unexpected text"
            );
            continue;
        }
        ensure!(node.is_element(), "{at}: unexpected XML instruction");
        let tag = node.tag_name().name();
        ensure!(
            node.namespaces().len() == 0,
            "{at}: XML namespaces are unsupported"
        );
        for attr in node.attributes() {
            ensure!(
                node == root && attr.name() == "Sdk" && attr.namespace().is_none(),
                "{}: unsupported attribute '{}' on <{tag}>",
                location(attr.range().start),
                attr.name()
            );
        }
        ensure!(seen.insert(tag), "{at}: duplicate <{tag}>");
        match (parent, tag) {
            (None, "Project") => ensure!(
                node.attribute("Sdk") == Some(SDK),
                "{at}: expected Sdk=\"{SDK}\""
            ),
            (Some("Project"), "PropertyGroup") => {}
            (Some("PropertyGroup"), "OutputType" | "LangVersion" | "AssemblyName") => {
                let text = node
                    .children()
                    .filter(Node::is_text)
                    .filter_map(|n| n.text())
                    .collect::<String>();
                let value = text.trim();
                match tag {
                    "OutputType" => {
                        ensure!(value == "Exe", "{at}: only OutputType Exe is supported")
                    }
                    "LangVersion" => {
                        ensure!(value == "14.0", "{at}: only LangVersion 14.0 is supported")
                    }
                    _ => {
                        ensure!(safe_name(value), "{at}: invalid AssemblyName '{value}'");
                        name = Some(value.to_owned());
                    }
                }
            }
            _ => bail!("{at}: unsupported element <{tag}>"),
        }
    }
    name.map_or_else(|| default_name(path), Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_load_without_overwriting() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("Hello");
        Project::create(&dir)?;
        let project = Project::load(Some(&dir))?;
        assert_eq!(project.name, "Hello");
        assert_eq!(project.directory, dir);
        assert_eq!(project.files, [dir.join("Program.csxx")]);
        assert_eq!(fs::read_to_string(&project.files[0])?, PROGRAM);
        assert!(Project::create(&dir).is_err());
        fs::remove_file(dir.join("Hello.csxxproj"))?;
        fs::write(&project.files[0], "existing")?;
        assert!(Project::create(&dir).is_err());
        assert!(!dir.join("Hello.csxxproj").exists());
        assert_eq!(fs::read_to_string(&project.files[0])?, "existing");
        Ok(())
    }

    #[test]
    fn discovery_is_sorted_and_excludes_generated_and_linked_sources() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let manifest = dir.join("App.csxxproj");
        fs::write(&manifest, r#"<Project Sdk="CSharpX.Sdk"/>"#)?;
        assert!(Project::load(Some(dir)).is_err());
        for folder in ["src", ".git", ".cache", "bin", "src/obj"] {
            fs::create_dir(dir.join(folder))?;
            fs::write(dir.join(folder).join("B.csxx"), "")?;
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir, dir.join("loop"))?;
            std::os::unix::fs::symlink(dir.join("src/B.csxx"), dir.join("link.csxx"))?;
        }
        let source = dir.join("A.csxx");
        fs::write(&source, "")?;
        let project = Project::load(Some(&manifest))?;
        assert_eq!(project.name, "App");
        assert_eq!(project.files, [source.clone(), dir.join("src/B.csxx")]);
        fs::write(dir.join("Other.csxxproj"), "")?;
        assert!(Project::load(Some(dir)).is_err());
        let single = Project::load(Some(&source))?;
        assert_eq!(single.name, "A");
        assert_eq!(single.files, [source]);
        Ok(())
    }

    #[test]
    fn project_name_can_override_the_filename() -> Result<()> {
        let xml = r#"<Project Sdk="CSharpX.Sdk">
            <PropertyGroup><AssemblyName>CaféMenu.Tools</AssemblyName></PropertyGroup>
        </Project>"#;
        assert_eq!(
            parse_project(Path::new("Test.csxxproj"), xml)?,
            "CaféMenu.Tools"
        );
        Ok(())
    }

    #[test]
    fn unsupported_settings_report_the_manifest_and_line() {
        let path = Path::new("Test.csxxproj");
        for invalid in [
            "<LangVersion>latest</LangVersion>",
            "<OutputType>Library</OutputType>",
            "<AssemblyName>../escape</AssemblyName>",
            "<AssemblyName Condition='false'>A</AssemblyName>",
            "<LangVersion>14.0</LangVersion><LangVersion>14.0</LangVersion>",
            "<ProjectReference Include='Other.csxxproj'/>",
        ] {
            let xml = format!(
                "<Project Sdk=\"CSharpX.Sdk\">\n<PropertyGroup>\n{invalid}\n</PropertyGroup></Project>"
            );
            let error = parse_project(path, &xml).unwrap_err().to_string();
            assert!(error.starts_with("Test.csxxproj:3:"), "{error}");
        }
    }
}
