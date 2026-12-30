//! Package metadata shared by the loader and the explicit package commands.
//! The checker never consults git. It only needs the selected pin and files.
use super::{
    At, BTreeMap, Check, Key, ManifestError, Node, Plain, Value, in_range, is_range, yaml,
};
use rcl_contract::manifest::{Operation, operation};
use rcl_contract::yaml::Node as ContractNode;

/// The source of a package named in a project or by a dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dependency {
    /// A directory relative to the project root.
    Path(String),
    /// A repository and an accepted range of release versions.
    Git {
        /// The exact spelling of the source in the manifest.
        git: String,
        /// The range required by the importing package.
        version: String,
    },
}

/// One immutable selection of a package from a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    /// Selected release number.
    pub version: String,
    /// Repository named by every importer.
    pub git: String,
    /// Commit to fetch even if a tag moves.
    pub commit: String,
    /// Digest of the sorted list of paths and file digests.
    pub sha256: String,
}

impl Pin {
    /// Whether this release satisfies the source required by an importer.
    pub fn satisfies(&self, dependency: &Dependency) -> bool {
        matches!(dependency, Dependency::Git { git, version }
            if git == &self.git && version_matches(version, &self.version))
    }
}

/// Packages selected in runcil.lock, by the name of the package.
pub type Pins = BTreeMap<String, Pin>;

/// The checked contents of a project package's package.yaml.
#[derive(Clone, Debug)]
pub struct Package {
    /// Package name, qualified by publisher.
    pub name: String,
    /// Release number, when supplied.
    pub version: Option<String>,
    /// The package's own set of permitted imports.
    pub packages: BTreeMap<String, Dependency>,
    /// Named public strings, resolved when checking an import.
    pub constants: BTreeMap<String, String>,
    /// Operations in declaration order.
    pub operations: Vec<Operation>,
    /// The relative module exporting types and templates, when present.
    pub types: Option<String>,
    /// Whether this package requires explicit approval in allow.native.
    pub native: bool,
}

/// Whether the argument is a version range of project.md, section 2.1.
pub fn valid_range(range: &str) -> bool {
    is_range(range)
}

/// Whether a three-part package version satisfies a project range.
pub fn version_matches(range: &str, version: &str) -> bool {
    is_range(range) && is_version(version) && in_range(range, version)
}

fn is_version(s: &str) -> bool {
    !s.starts_with('^') && is_range(s)
}

fn document<T>(
    data: &[u8],
    read: impl FnOnce(&mut Check, &Node) -> T,
) -> Result<T, Vec<ManifestError>> {
    let mut check = Check { errors: vec![] };
    let root = yaml::parse(data, &mut check.errors).map_err(|error| vec![error])?;
    let value = read(&mut check, &root);
    if check.errors.is_empty() {
        Ok(value)
    } else {
        check.errors.sort_by_key(|e| (e.line, e.column));
        Err(check.errors)
    }
}

/// Parse all entries of a lock file, including those unused by a program.
///
/// # Errors
///
/// Reports invalid keys and values at their positions in the file.
pub fn parse_lock(data: &[u8]) -> Result<Pins, Vec<ManifestError>> {
    document(data, |check, root| {
        let mut pins = Pins::new();
        let fields = check.map(root, "the lock file").unwrap_or_default();
        check.required(root.at, fields, &["packages"]);
        for (key, value) in fields {
            if key.text != "packages" {
                check.unknown(key, "the lock file", "packages");
                continue;
            }
            for (name, entry) in check.map(value, "packages").unwrap_or_default() {
                check.package_name(name.at, &name.text);
                let items = check.map(entry, "a locked package").unwrap_or_default();
                check.required(entry.at, items, &["git", "version", "commit", "sha256"]);
                let mut pin = Pin {
                    git: String::new(),
                    version: String::new(),
                    commit: String::new(),
                    sha256: String::new(),
                };
                for (field, node) in items {
                    let Some(text) = check.filled(node, &field.text) else {
                        continue;
                    };
                    let hex = text
                        .bytes()
                        .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'));
                    match field.text.as_str() {
                        "git" => pin.git = text,
                        "version" => {
                            check.version(node.at, &text);
                            pin.version = text;
                        }
                        "commit" => {
                            if !hex || !matches!(text.len(), 40 | 64) {
                                check.misfit(
                                    node.at,
                                    "commit needs 40 or 64 lowercase hexadecimal digits",
                                );
                            }
                            pin.commit = text;
                        }
                        "sha256" => {
                            if !hex || text.len() != 64 {
                                check.misfit(
                                    node.at,
                                    "sha256 needs 64 lowercase hexadecimal digits",
                                );
                            }
                            pin.sha256 = text;
                        }
                        _ => check.unknown(
                            field,
                            "a locked package",
                            "git, version, commit and sha256",
                        ),
                    }
                }
                pins.insert(name.text.clone(), pin);
            }
        }
        pins
    })
}

impl Package {
    /// Parse package.yaml. A native declaration grants no permissions.
    ///
    /// # Errors
    ///
    /// Returns schema and operation errors with their line and column.
    pub fn parse(data: &[u8]) -> Result<Self, Vec<ManifestError>> {
        document(data, |check, root| {
            let fields = check.map(root, "a package").unwrap_or_default();
            check.required(root.at, fields, &["package", "language", "operations"]);
            let name = fields
                .iter()
                .find(|(k, _)| k.text == "package")
                .and_then(|(_, node)| {
                    let name = check.filled(node, "package")?;
                    check.package_name(node.at, &name);
                    Some(name)
                })
                .unwrap_or_default();
            let mut out = Self {
                name,
                version: None,
                packages: BTreeMap::new(),
                operations: vec![],
                constants: BTreeMap::new(),
                types: None,
                native: false,
            };
            for (key, node) in fields {
                match key.text.as_str(){
                    "package"=>{},
                    "language"=>check.language(node),
                    "version"=>if let Some(version)=check.string(node,"version"){check.version(node.at,&version);out.version=Some(version);},
                    "description"|"license"=>{check.filled(node,&key.text);},
                    "native"=>{check.map(node,"native");out.native=true;},
                    "packages"=>check.packages(node,&mut out.packages,false),
                    "types"=>if let Some(path)=check.string(node,"types") {
                        check.module_path(node.at,&path);
                        out.types=Some(path);
                    },
                    "constants"=>{},
                    "operations"=>for (key,entry) in check.map(node,"operations").unwrap_or_default(){
                        if !key.text.split('.').all(operation_name){
                            check.misfit(key.at,"invalid operation name");
                        }
                        if let Some(op)=check.operation(&out.name,&key.text,entry){
                            out.operations.push(op);
                        }
                    },
                    _=>check.unknown(key,"a package","package, language, version, description, license, operations, constants, types, packages and native"),
                }
            }
            // A constant and an operation cannot share a name, regardless of
            // which mapping comes first in the document.
            if let Some((_, node)) = fields.iter().find(|(k, _)| k.text == "constants") {
                for (key, value) in check.map(node, "constants").unwrap_or_default() {
                    if let Err(error) =
                        rcl_contract::manifest::check_constant_name(&key.text, &out.operations)
                    {
                        check.misfit(key.at, error.0);
                    } else if let Some(text) = check.string(value, &key.text) {
                        out.constants.insert(key.text.clone(), text);
                    }
                }
            }
            out
        })
    }
}

fn operation_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase()) && s.bytes().all(|c| c.is_ascii_alphanumeric())
}

impl Check {
    fn required(&mut self, at: At, keys: &[(Key, Node)], required: &[&str]) {
        for name in required {
            if !keys.iter().any(|(key, _)| key.text == *name) {
                self.misfit(at, format!("the key {name} is missing"));
            }
        }
    }

    fn version(&mut self, at: At, text: &str) {
        if !is_version(text) {
            self.misfit(at, "version needs three numbers without leading zeros");
        }
    }

    fn module_path(&mut self, at: At, path: &str) {
        let ok = path
            .strip_prefix("./")
            .and_then(|p| p.strip_suffix(".rcl"))
            .is_some_and(|p| {
                p.split('/').all(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                })
            });
        if !ok {
            self.misfit(
                at,
                "expected a path such as ./dir/file.rcl inside the package",
            );
        }
    }

    fn operation(&mut self, package: &str, name: &str, entry: &Node) -> Option<Operation> {
        // Reuse the contract reader for timeout, once and managed keys.
        // Preserve the typed YAML checks on this side of the conversion.
        let mut fields = Vec::new();
        for (key, node) in self.map(entry, "an operation")? {
            let value = if key.text == "manages" {
                let mut managed = Vec::new();
                for (field, v) in self.map(node, "manages")? {
                    let item = match field.text.as_str() {
                        "key" => ContractNode::Seq(
                            self.strings(v, "key")?
                                .into_iter()
                                .map(|(at, s)| {
                                    if !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                                        || !s
                                            .bytes()
                                            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                                    {
                                        self.misfit(at, "a managed key must name a parameter");
                                    }
                                    ContractNode::Scalar(s)
                                })
                                .collect(),
                        ),
                        "part" => match &*v.value {
                            Value::Plain(s) if yaml::resolve(s) == Plain::Bool => {
                                ContractNode::Scalar(s.to_ascii_lowercase())
                            }
                            _ => {
                                self.misfit(v.at, "part must be a boolean");
                                return None;
                            }
                        },
                        _ => ContractNode::Scalar(self.string(v, &field.text)?),
                    };
                    managed.push((field.text.clone(), item));
                }
                ContractNode::Map(managed)
            } else {
                let text = self.string(node, &key.text)?;
                if key.text == "module" {
                    self.module_path(node.at, &text);
                }
                ContractNode::Scalar(text)
            };
            fields.push((key.text.clone(), value));
        }
        match operation(package, name, &ContractNode::Map(fields)) {
            Ok(op) => Some(op),
            Err(error) => {
                self.misfit(entry.at, error.0);
                None
            }
        }
    }
}

impl super::Manifest {
    /// Insert a package entry while keeping the rest of the user's document,
    /// including comments. A new manifest starts at language version 1.
    ///
    /// # Errors
    ///
    /// Returns an error if the source is invalid, already exists, or cannot
    /// be inserted without also changing other settings.
    pub fn adding(data: &str, name: &str, source: &Dependency) -> Result<String, String> {
        let guard = |errors: Vec<ManifestError>| format!("runcil.yaml:{}", errors[0]);
        let mut wanted = Self::parse(data.as_bytes()).map_err(guard)?;
        if wanted
            .packages
            .insert(name.into(), source.clone())
            .is_some()
        {
            return Err(format!("runcil.yaml already names {name}"));
        }
        let mut check = Check { errors: vec![] };
        check.package_name((1, 1), name);
        if let Some(error) = check.errors.first() {
            return Err(error.message.clone());
        }
        let quote = |text: &str| format!("'{}'", text.replace('\'', "''"));
        let value = match source {
            Dependency::Path(path) => format!("path: {}", quote(path)),
            Dependency::Git { git, version } => {
                format!("git: {}, version: {}", quote(git), quote(version))
            }
        };
        let row = format!("{name}: {{{value}}}");
        let mut result = data.to_owned();
        let root = yaml::parse(data.as_bytes(), &mut vec![]).map_err(|e| e.to_string())?;
        let entries = check
            .map(&root, "the project")
            .ok_or("expected a project manifest")?;
        let packages = entries
            .iter()
            .find(|(k, _)| k.text == "packages")
            .map(|(_, v)| v);
        let mapping = packages.unwrap_or(&root);
        let fields = check.map(mapping, "packages").ok_or("expected a mapping")?;
        let (line, column) = mapping.at;
        let before: usize = data
            .split_inclusive('\n')
            .take(line - 1)
            .map(str::len)
            .sum();
        let start = before
            + data[before..]
                .chars()
                .take(column - 1)
                .map(char::len_utf8)
                .sum::<usize>();
        let newline = if data.contains("\r\n") { "\r\n" } else { "\n" };
        if data[start..].starts_with('{') {
            let add = if packages.is_some() {
                row
            } else {
                format!("packages: {{{row}}}")
            };
            let comma = if fields.is_empty() { "" } else { ", " };
            result.insert_str(start + 1, &format!("{add}{comma}"));
        } else if let Some((first, _)) = fields.first() {
            let indent = " ".repeat(first.at.1 - 1);
            let add = if packages.is_some() {
                row
            } else {
                format!("packages:{newline}{indent}  {row}")
            };
            let offset = data
                .split_inclusive('\n')
                .take(first.at.0 - 1)
                .map(str::len)
                .sum();
            result.insert_str(offset, &format!("{indent}{add}{newline}"));
        }
        let inserted = Self::parse(result.as_bytes()).map_err(guard)?;
        // Inserting a row can move ansible.accept. Its paths and their order
        // must stay the same, but diagnostic positions belong to the new text.
        for (old, new) in wanted.accept.iter_mut().zip(&inserted.accept) {
            (old.line, old.column) = (new.line, new.column);
        }
        if inserted != wanted {
            return Err("cannot insert the dependency without changing other settings".into());
        }
        Ok(result)
    }
}
