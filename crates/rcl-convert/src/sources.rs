//! The `src` of `template` and `copy` with a name that is not literal. A
//! template and `@embed` of Runcil have a fixed path, so one task becomes a
//! task for each file that the input has for the name.

use std::path::PathBuf;

use crate::args::{Arg, Args, Form};
use crate::by_system::{self, Names};
use crate::jinja::{self, Expr, Op, Piece};
use crate::play::{Found, Inherit, Play, Reason, names_in};
use crate::source::Item;
use crate::typed::{Absent, Ty};
use crate::value::Scalar;
use crate::yaml::{Kind, Node};

/// One controller input. The name is portable, even when an anchored
/// expression selects an exact path outside the normal search directories.
pub(crate) struct FileSource {
    /// Name for the exported asset.
    pub(crate) name: String,
    /// Path of the selected file.
    pub(crate) path: PathBuf,
    /// Whether the input used an explicit base such as playbook_dir.
    pub(crate) anchored: bool,
    /// Bytes read from this file.
    pub(crate) bytes: Vec<u8>,
    /// Unix permissions when the task requests them.
    pub(crate) mode: Option<u32>,
}

/// Parse one leading role or playbook anchor with a literal path suffix.
pub(crate) fn anchored(arg: &Arg) -> Option<(&str, &str)> {
    let Some(Scalar::Template(text)) = arg.scalar() else {
        return None;
    };
    let (anchor, rest) = text.strip_prefix("{{").and_then(|s| s.split_once("}}/"))?;
    if rest.is_empty()
        || rest.ends_with('/')
        || rest.starts_with('/')
        || rest.contains(['\\', '\0', '\n', '\r'])
        || jinja::has_marks(rest)
        || rest.ends_with("/.")
        || rest.ends_with("/..")
    {
        return None;
    }
    let anchor = anchor.trim();
    matches!(anchor, "role_name" | "playbook_dir").then_some((anchor, rest))
}

/// Get a possible directory destination's leaf without reading or resolving
/// the source. Validate the destination before looking up the input file.
pub(crate) fn source_leaf(arg: &Arg) -> Option<&str> {
    let path = arg
        .literal_text()
        .or_else(|| anchored(arg).map(|(_, rest)| rest))?;
    path.rsplit('/').next()
}

/// An earlier directory or unreadable path cannot be replaced by a
/// different file. Preserving permissions also rejects symbolic links.
pub(crate) fn selected_source(
    dirs: &[PathBuf],
    folder: &str,
    name: &str,
    preserve: bool,
) -> Result<Option<PathBuf>, Reason> {
    use std::path::{Component, Path};

    let file = Path::new(name);
    if name.ends_with('/') || !file.components().all(|c| matches!(c, Component::Normal(_))) {
        return if preserve {
            Err("mode: preserve needs a fixed relative source file".into())
        } else {
            Ok(None)
        };
    }
    let nested = (!file.starts_with(folder)).then(|| Path::new(folder).join(file));
    let places: Vec<&Path> = nested.as_deref().into_iter().chain([file]).collect();
    first_of(dirs, &places, name, preserve)
}

/// The file that `{% include name %}` of a template reads. Jinja2 looks below
/// `templates` for every name, also for `templates/x`.
pub(crate) fn included_source(dirs: &[PathBuf], name: &str) -> Result<Option<PathBuf>, Reason> {
    use std::path::{Component, Path};

    let file = Path::new(name);
    if name.ends_with('/') || !file.components().all(|c| matches!(c, Component::Normal(_))) {
        return Ok(None);
    }
    let nested = Path::new("templates").join(file);
    first_of(dirs, &[&nested, file], name, false)
}

/// The first of `places` below one of `dirs`.
fn first_of(
    dirs: &[PathBuf],
    places: &[&std::path::Path],
    name: &str,
    preserve: bool,
) -> Result<Option<PathBuf>, Reason> {
    let probe = if preserve {
        crate::disk::local_candidate
    } else {
        crate::disk::file_candidate
    };
    for dir in dirs {
        for candidate in places {
            match probe(dir, candidate) {
                Ok(path) => return Ok(Some(path)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) if preserve => {
                    return Err(
                        "mode: preserve needs a regular source file without symbolic links".into(),
                    );
                }
                Err(_) => {
                    return Err(format!(
                        "expected a readable regular source file for {name}"
                    ));
                }
            }
        }
    }
    Ok(None)
}

/// An error if a role that calls this one has the file too, and `found` stands
/// beside the tasks. Ansible looks into the calling roles before.
pub(crate) fn not_of_a_caller(
    p: &mut Play<'_>,
    folder: &str,
    name: &str,
    found: &std::path::Path,
) -> Result<(), Reason> {
    if p.outer.sources.role.is_none() {
        return Ok(());
    }
    let real = |path: PathBuf| crate::disk::canonicalize(&path).ok();
    let place = real(found.to_owned());
    let own = [p.dir.join(folder).join(name), p.dir.join(name)];
    if own.into_iter().any(|path| real(path) == place) {
        return Ok(());
    }
    // Another caller can have no such file.
    p.scoped_source = true;
    p.by_caller = true;
    match selected_source(&p.outer.sources.callers, folder, name, false) {
        Ok(None) => Ok(()),
        _ => Err(format!(
            "the source {name} stands beside the tasks and in a role that calls this one, and Ansible takes that one: put the file into {folder}/ of the role"
        )),
    }
}

/// An error if a role that calls this one has a file that the task can choose
/// and `rules` do not have. Ansible looks into the calling roles too.
pub(crate) fn not_only_of_a_caller(
    p: &mut Play<'_>,
    folder: &str,
    names: &Names,
    rules: &[by_system::Rule],
    node: &Node,
) -> Result<(), Reason> {
    let callers = &p.outer.sources.callers;
    // Without another name to choose, the scenario stops where this role has
    // no file.
    if callers.is_empty() || names.one() && !names.skip {
        return Ok(());
    }
    let dirs: Vec<PathBuf> = callers
        .iter()
        .flat_map(|dir| [dir.join(folder), dir.clone()])
        .collect();
    p.scoped_source = true;
    p.by_caller = true;
    let (theirs, _) = names.rules(&dirs, node.get("when"))?;
    match theirs
        .iter()
        .find(|their| rules.iter().all(|own| own.file != their.file))
    {
        Some(their) => Err(format!(
            "a role that calls this one has the file {}, and Ansible can take it: put the file into {folder}/ of the role",
            their.file
        )),
        None => Ok(()),
    }
}

/// Select a file once for both the content and any preserved permissions.
pub(crate) fn file_source(
    p: &mut Play<'_>,
    module: &str,
    arg: &Arg,
    preserve: bool,
) -> Result<FileSource, Reason> {
    use crate::disk;
    use std::path::{Component, Path};

    let (kind, folder) = if module == "template" {
        ("template", "templates")
    } else {
        ("file", "files")
    };
    let (name, path, anchored) = if let Some(name) = arg.literal_text() {
        let rel = Path::new(name);
        if module == "copy"
            && (name.ends_with('/') || rel.components().any(|c| !matches!(c, Component::Normal(_))))
        {
            return Err(format!(
                "the source {name} is not a file below the playbook"
            ));
        }
        let dirs = p.search();
        let path = selected_source(&dirs, folder, name, preserve)?
            .ok_or_else(|| format!("the {kind} {name} is not in {folder}/ next to the playbook"))?;
        not_of_a_caller(p, folder, name, &path)?;
        (name.to_owned(), path, false)
    } else {
        let (anchor, rest) = anchored(arg).ok_or("a src that is not literal is not converted")?;
        p.scoped_source = true;
        let path = resolve(p, module, anchor, rest, preserve)?;
        (p.project.asset_name(&path), path, true)
    };
    let (bytes, mode) = disk::source(&path, preserve)
        .map_err(|e| format!("the {kind} {name} cannot be read: {e}"))?;
    if let Some(bits) = mode
        && bits > 0o777
    {
        return Err(format!(
            "mode: preserve on {name} would copy special bits ({bits:#o}). Give the intended mode explicitly in octal"
        ));
    }
    Ok(FileSource {
        name,
        path,
        anchored,
        bytes,
        mode,
    })
}

/// Discovery and rendering must see the same template, even if a normal
/// search would find a different file under templates/. Failed lookups
/// contribute no variables. The task itself reports the failure.
pub(crate) fn anchored_template(p: &Play<'_>, src: &str) -> Option<Vec<String>> {
    let arg = Arg::string(src);
    let (anchor, rest) = anchored(&arg)?;
    let text = resolve(p, "template", anchor, rest, false)
        .ok()
        .and_then(crate::disk::words);
    Some(text.into_iter().collect())
}

/// Resolve an input without reserving any path in the generated project.
fn resolve(
    p: &Play<'_>,
    module: &str,
    anchor: &str,
    rest: &str,
    preserve: bool,
) -> Result<PathBuf, Reason> {
    use std::path::{Component, Path};
    let scope = &p.outer.sources;
    match anchor {
        "playbook_dir" => {
            let dir = scope
                .book
                .as_deref()
                .ok_or("a source under playbook_dir needs its calling playbook")?;
            let file = crate::disk::local_file(dir, Path::new(rest))
                .ok_or("the source under playbook_dir must be a regular file inside the selected project without symbolic links")?;
            Ok(file)
        }
        "role_name" => {
            if p.local_binding("role_name").is_some() {
                return Err("a local variable hides role_name in this source path".into());
            }
            let (role, dir) = scope
                .role
                .as_ref()
                .ok_or("a source under role_name needs a role")?;
            // A role invoked by a relative path can have that entire path
            // as its name. Do not turn it into the directory's last component.
            // A role of a collection has the name after the collection.
            let short = crate::roles::name_in_collection(role, dir).map(|(_, name)| name);
            let known = short.is_some() || *role == crate::roles::name_of(dir);
            let role = short.as_ref().unwrap_or(role);
            if role.is_empty()
                || !role
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
                || !known
                || !Path::new(rest)
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(
                    "a source under role_name needs a simple role name and a fixed relative path"
                        .into(),
                );
            }
            let name = format!("{role}/{rest}");
            let kind = if module == "template" {
                "templates"
            } else {
                "files"
            };
            let dirs = p.search();
            let found = selected_source(&dirs, kind, &name, preserve)?
                .ok_or_else(|| format!("the source {name} is missing"))?;
            if preserve {
                return Ok(found);
            }
            let path = dirs.iter().find_map(|dir| {
                let rel = found.strip_prefix(dir).ok()?;
                crate::disk::local_file(dir, rel)
            }).ok_or("the source under role_name must be a regular project file without symbolic links")?;
            Ok(path)
        }
        _ => Err("a src that is not literal is not converted".into()),
    }
}

/// The keywords of a loop over a list that stands in the task.
const LOOPS: [&str; 3] = ["loop", "with_items", "with_list"];

impl Play<'_> {
    /// The tasks for the files that `src` of the task can name. `key` is the
    /// module as the task writes it. `None` if `src` is one name, or if the
    /// input does not say which files it can name. `ignores` says that the task
    /// or its block ignores errors.
    pub(crate) fn by_source(
        &mut self,
        node: &Node,
        key: &str,
        module: &str,
        ignores: bool,
    ) -> Result<Option<Vec<Node>>, Reason> {
        if let Some(tasks) = each_item(node, key) {
            if ignores && node.get("register").is_some() {
                return Err("a registered file loop that ignores errors is not converted".into());
            }
            self.note(node.line, crate::modules::ENDS_EARLY.to_owned());
            return Ok(Some(tasks));
        }
        let Some(src) = node.get(key).and_then(|o| o.get("src")) else {
            return Ok(None);
        };
        let file = Arg::of(src);
        let Some(Scalar::Template(text)) = file.scalar() else {
            return Ok(None);
        };
        // Two steps cannot give one result.
        let one = node.get("register").is_some();
        let put = |task: &mut Node, name: &str| {
            let Some(mut options) = task.get(key).cloned() else {
                return;
            };
            by_system::set(&mut options, "src", by_system::scalar(src, name));
            by_system::set(task, key, options);
        };
        if let Some(Ok(names)) = Names::of(node, &file) {
            let kind = if module == "template" {
                "templates"
            } else {
                "files"
            };
            let dirs = self.search();
            let dirs: Vec<PathBuf> = dirs
                .iter()
                .flat_map(|d| [d.join(kind), d.clone()])
                .collect();
            let (rules, unknown) = names.rules(&dirs, node.get("when"))?;
            not_only_of_a_caller(self, kind, &names, &rules, node)?;
            if rules.is_empty() && !names.skip || one && rules.len() > 1 {
                return Ok(None);
            }
            if !unknown.is_empty() {
                self.note(node.line, by_system::left_out(&unknown));
            }
            if !names.skip && !rules.iter().any(by_system::Rule::whole) {
                by_system::ends(node, ignores)?;
            }
            if by_system::looks_first(node, &file, &names, &dirs) {
                self.note(node.line, by_system::LOOKS_FIRST.to_owned());
            }
            return Ok(Some(by_system::per_file(
                node, &rules, names.skip, module, put,
            )));
        }
        let Some((name, given, all)) = self.names_of_source(text, node.line)? else {
            return Ok(None);
        };
        let mut files: Vec<(String, Vec<String>)> = Vec::new();
        for value in given {
            let Some(file) = source_name(text, &name, &value) else {
                return Ok(None);
            };
            let Some(value) = value.text() else {
                return Ok(None);
            };
            match files.iter_mut().find(|(f, _)| *f == file) {
                Some((_, values)) => values.push(value),
                None => files.push((file, vec![value])),
            }
        }
        if one && files.len() > 1 {
            return Ok(None);
        }
        let test = |values: &[String]| {
            let quoted: Vec<String> = values.iter().map(|v| format!("'{v}'")).collect();
            match quoted.as_slice() {
                [one] => format!("{name} == {one}"),
                _ => format!("{name} in [{}]", quoted.join(", ")),
            }
        };
        let mut out = Vec::new();
        if !all {
            by_system::ends(node, ignores)?;
            let known: Vec<String> = files.iter().flat_map(|(_, v)| v.clone()).collect();
            self.chosen.push(crate::roles::Chosen {
                name: name.clone(),
                known: known.clone(),
                text: text.clone(),
                folder: if module == "template" {
                    "templates"
                } else {
                    "files"
                },
                dirs: self.search(),
            });
            let text = format!("{name} names a file that the converted playbook does not have");
            out.extend(by_system::stop(
                node,
                &format!("not ({})", test(&known)),
                &text,
            ));
        }
        let several = files.len() > 1;
        for (file, values) in &files {
            let condition = several.then(|| test(values));
            let mut task = by_system::under(node, condition.as_slice());
            put(&mut task, file);
            out.push(task);
        }
        Ok(Some(out))
    }

    /// Each source has its own step, but a consumer of the registered name
    /// sees the whole task, including the first file when the last one did
    /// not change. Steps left out for another system have no result to read.
    pub(crate) fn source_steps(
        &mut self,
        tasks: &[Node],
        register: Option<&str>,
        end: usize,
        outer: &Inherit,
    ) -> Result<Vec<Item>, Reason> {
        let mut out = Vec::new();
        let mut results = Vec::new();
        for task in tasks {
            let steps = self.task(task, end, outer)?;
            if let Some(name) = register
                && !steps.is_empty()
            {
                let Some(Found::Bound(binding)) = self.lookup(name) else {
                    return Err("a file of the loop gives no result".into());
                };
                results.push(binding);
            }
            out.extend(steps);
        }
        if let Some(name) = register
            && let Some(mut last) = results.pop()
        {
            let result = self
                .st
                .registered
                .get_mut(&last.ident)
                .ok_or("a file of the loop has no registered result")?;
            result.others.extend(results.into_iter().map(|b| b.ident));
            last.ty = Ty::Result(crate::typed::Kind::Loop);
            self.bind(name, last);
        }
        Ok(out)
    }

    /// The variable in a source name, its possible values and whether
    /// this list is complete. A task may give a number or a boolean.
    fn names_of_source(
        &mut self,
        text: &str,
        line: usize,
    ) -> Result<Option<(String, Vec<Scalar>, bool)>, Reason> {
        let Some(name) = only_name(text) else {
            return Ok(None);
        };
        let binding = match self.var(&name)? {
            Some(Found::Bound(b)) => b,
            Some(Found::Value(Arg::Scalar {
                value,
                text: Some(_),
                ..
            })) => return Ok(Some((name, vec![value], true))),
            Some(Found::Value(_)) => return Ok(None),
            Some(Found::Hidden(reason)) => return Err(reason),
            None => match self.hinted(&name, line) {
                Some(b) => b?,
                None => return Ok(None),
            },
        };
        if binding.secret || binding.ty != Ty::Str || binding.absent != Absent::Never {
            return Ok(None);
        }
        // A caller can override a string default with a boolean or number.
        // The text of that argument has already lost its type by the time
        // a per-file condition runs. Check each call before it is adapted.
        if let Some(take) = self.st.takes.iter_mut().find(|t| t.ident == binding.ident) {
            if take.default_yaml_type.is_some_and(|ty| ty != "str") {
                return Ok(None);
            }
            take.checked_type = Some("str");
        }
        if let Some(known) = binding.known {
            return Ok(Some((name, vec![Scalar::Str(known)], true)));
        }
        let given = &binding.given;
        // U+0000 stands for a part of the text that the input does not give.
        let whole = |t: &String| !t.contains(['\0', '\'', '\\']);
        let usable = !given.texts.is_empty() && given.texts.iter().all(whole);
        // A list of texts that is complete can still leave out plain words.
        Ok(usable.then(|| {
            (
                name,
                given.texts.iter().cloned().map(Scalar::Str).collect(),
                false,
            )
        }))
    }
}

/// Whether a source with this name can be `file`: every expression in the name
/// stands for any text.
pub(crate) fn can_be(src: &str, file: &str) -> bool {
    let Ok(pieces) = jinja::pieces(src) else {
        return false;
    };
    let mut rest = file;
    let mut any = false;
    for (i, piece) in pieces.iter().enumerate() {
        let Piece::Text(text) = piece else {
            any = true;
            continue;
        };
        let last = i + 1 == pieces.len();
        rest = match rest.find(text.as_str()) {
            Some(0) if !any && !last => &rest[text.len()..],
            Some(_) if last && any && rest.ends_with(text.as_str()) => "",
            Some(at) if any && !last => &rest[at + text.len()..],
            _ if !any && last && rest == text => "",
            _ => return false,
        };
        any = false;
    }
    any || rest.is_empty()
}

/// The only variable in the text of a template, if it has one.
fn only_name(text: &str) -> Option<String> {
    fn names(e: &Expr, out: &mut Vec<String>) -> Option<()> {
        match e {
            Expr::Name(n) => out.push(n.clone()),
            Expr::Str(_) => {}
            Expr::Op(Op::Concat, a, b) => {
                names(a, out)?;
                names(b, out)?;
            }
            Expr::Filter(e, f, args) if f == "basename" && *args == jinja::Args::default() => {
                names(e, out)?;
            }
            Expr::Filter(e, f, args) if matches!(f.as_str(), "default" | "d") => {
                names(e, out)?;
                if let Some(other) = crate::sets::default_args(args).ok()?.0 {
                    names(other, out)?;
                }
            }
            _ => return None,
        }
        Some(())
    }
    let mut out = Vec::new();
    for piece in jinja::pieces(text).ok()? {
        match piece {
            Piece::Text(_) => {}
            Piece::Insert(e) => names(&e, &mut out)?,
            Piece::Tag(..) => return None,
        }
    }
    out.dedup();
    <[String; 1]>::try_from(out).ok().map(|[name]| name)
}

/// The text of a template where the variable `name` has the text `value`.
pub(crate) fn filled(text: &str, name: &str, value: &str) -> Option<String> {
    source_name(text, name, &Scalar::Str(value.to_owned()))
}

/// Keep the type through each filter. Only interpolation and `~` turn
/// a value into text. For example, `false` is false and `"False"` is true.
fn source_name(text: &str, name: &str, value: &Scalar) -> Option<String> {
    fn fill(e: &Expr, name: &str, value: &Scalar) -> Option<Scalar> {
        Some(match e {
            Expr::Name(n) if n == name => value.clone(),
            Expr::Str(s) => Scalar::Str(s.clone()),
            Expr::Op(Op::Concat, a, b) => {
                Scalar::Str(fill(a, name, value)?.text()? + &fill(b, name, value)?.text()?)
            }
            Expr::Filter(e, f, args) if matches!(f.as_str(), "default" | "d") => {
                let (other, also_false) = crate::sets::default_args(args).ok()?;
                let part = fill(e, name, value)?;
                let empty = match &part {
                    Scalar::Str(s) => s.is_empty(),
                    Scalar::Bool(b) => !b,
                    Scalar::Int(n) => *n == 0,
                    Scalar::Float(n) => *n == 0.0,
                    _ => return None,
                };
                if also_false && empty {
                    match other {
                        Some(other) => fill(other, name, value)?,
                        None => Scalar::Str(String::new()),
                    }
                } else {
                    part
                }
            }
            Expr::Filter(e, f, args) if f == "basename" && *args == jinja::Args::default() => {
                let Scalar::Str(path) = fill(e, name, value)? else {
                    return None;
                };
                Scalar::Str(path.rsplit('/').next().unwrap_or_default().to_owned())
            }
            _ => return None,
        })
    }
    let mut out = String::new();
    for piece in jinja::pieces(text).ok()? {
        match piece {
            Piece::Text(t) => out.push_str(&t),
            Piece::Insert(e) => out.push_str(&fill(&e, name, value)?.text()?),
            Piece::Tag(..) => return None,
        }
    }
    Some(out)
}

/// Split a short call before substituting the item. A space or an equals
/// sign in a file name must not create another option. The values of
/// `key=value` are strings, even when YAML would read a number or a Boolean.
fn paired_task(node: &Node, key: &str) -> Option<Node> {
    let options = node.get(key)?;
    if options.scalar()?.quiet {
        return None;
    }
    let args = Args::of(key, options, Form::Pairs).ok()?;
    if !args.has(&["src"]) {
        return None;
    }
    let string = |text: &str| Node {
        kind: Kind::Scalar(crate::yaml::Scalar {
            text: text.to_owned(),
            plain: false,
            tag: None,
            quiet: false,
        }),
        ..options.clone()
    };
    let mut entries = Vec::new();
    for (name, value) in args.entries {
        entries.push((string(&name), string(value.raw()?)));
    }
    let mut task = node.clone();
    by_system::set(
        &mut task,
        key,
        Node {
            kind: Kind::Map(entries),
            ..options.clone()
        },
    );
    Some(task)
}

/// A separate task for each file known at conversion time. Template
/// variable discovery and the conversion itself see the same arguments.
pub(crate) fn each_item(node: &Node, key: &str) -> Option<Vec<Node>> {
    let list = LOOPS.iter().find_map(|k| node.get(k))?;
    let items = list.items()?;
    let paired = paired_task(node, key);
    let node = paired.as_ref().unwrap_or(node);
    let options = node.get(key)?;
    let source = Arg::of(options.get("src")?);
    let Scalar::Template(src) = source.scalar()? else {
        return None;
    };
    let mut item = "item";
    if let Some(control) = node.get("loop_control") {
        for (k, v) in control.entries()? {
            match k.text()? {
                "loop_var" => item = v.text()?,
                "label" => {}
                _ => return None,
            }
        }
    }
    if !reads(src, item) {
        return None;
    }
    if let Some(register) = node.get("register") {
        let name = register.text()?;
        // A later item cannot read the result of an earlier one. The name
        // belongs to the whole task. Per-item failure policies also depend
        // on the loop that the expansion removes.
        if name == item
            || node.entries()?.iter().any(|(key, value)| match key.text() {
                Some("register" | "name" | "loop_control") => false,
                Some("failed_when" | "changed_when" | "until" | "retries") => true,
                _ => still_reads(value, name),
            })
        {
            return None;
        }
    }
    let plain = |n: &Node| match n.entries() {
        Some(fields) => fields.iter().all(|(_, v)| literal(v)),
        None => literal(n),
    };
    if items.is_empty()
        || !items.iter().all(plain) && !fixed_sources(node, key, options, item, items)
    {
        return None;
    }
    let task = |value: &Node| {
        let mut task = node.clone();
        if let Kind::Map(entries) = &mut task.kind {
            entries.retain(|(k, _)| {
                k.text()
                    .is_none_or(|k| !LOOPS.contains(&k) && k != "loop_control")
            });
        }
        put_in(&mut task, item, value);
        for key in ["when", "changed_when", "failed_when"] {
            if let Some(test) = task.get(key) {
                let mut test = test.clone();
                in_tests(&mut test, item, value);
                by_system::set(&mut task, key, test);
            }
        }
        if still_reads(&task, item) {
            let mut vars = task.get("vars").cloned().unwrap_or(Node {
                kind: Kind::Map(Vec::new()),
                ..node.clone()
            });
            by_system::set(&mut vars, item, value.clone());
            by_system::set(&mut task, "vars", vars);
        }
        task
    };
    Some(items.iter().map(task).collect())
}

fn literal(n: &Node) -> bool {
    matches!(Arg::of(n).scalar(), Some(s) if !matches!(s, Scalar::Template(_)))
}

/// A destination can depend on the target without changing the file we
/// embed. Substitute the whole expression only in `dest`. A read elsewhere
/// could use it as a controller path or change when it is evaluated.
fn fixed_sources(node: &Node, key: &str, options: &Node, item: &str, items: &[Node]) -> bool {
    let field = |name| {
        let arg = Arg::of(options.get(name)?);
        let Scalar::Template(text) = arg.scalar()? else {
            return None;
        };
        let expr = text.strip_prefix("{{")?.strip_suffix("}}")?.trim();
        match jinja::parse(expr).ok()? {
            Expr::Attr(base, name) if matches!(*base, Expr::Name(ref n) if n == item) => Some(name),
            _ => None,
        }
    };
    let (Some(source), Some(target)) = (field("src"), field("dest")) else {
        return false;
    };
    if source == target
        || options
            .entries()
            .unwrap_or_default()
            .iter()
            .any(|(k, v)| !matches!(k.text(), Some("src" | "dest")) && still_reads(v, item))
        || node.entries().unwrap_or_default().iter().any(|(k, v)| {
            !k.text()
                .is_some_and(|k| k == key || LOOPS.contains(&k) || k == "loop_control")
                && still_reads(v, item)
        })
    {
        return false;
    }
    items.iter().all(|entry| {
        let Some(src) = entry.get(&source) else {
            return false;
        };
        if Arg::of(src).literal_text().is_none() || entry.get(&target).is_none() {
            return false;
        }
        entry
            .entries()
            .unwrap_or_default()
            .iter()
            .all(|(k, v)| match Arg::of(v).scalar() {
                Some(Scalar::Template(t)) => k.text() == Some(target.as_str()) && !reads(t, item),
                Some(_) => true,
                None => false,
            })
    })
}

/// Whether `text` has the word `name`.
fn reads(text: &str, name: &str) -> bool {
    let mut words = Vec::new();
    names_in(text, &mut words);
    words.iter().any(|w| w == name)
}

fn still_reads(node: &Node, name: &str) -> bool {
    match &node.kind {
        Kind::Scalar(s) => reads(&s.text, name),
        Kind::Seq(items) => items.iter().any(|n| still_reads(n, name)),
        Kind::Map(entries) => entries.iter().any(|(_, v)| still_reads(v, name)),
    }
}

/// Puts the literal `value` in the place of `{{ item }}` and `{{ item.field }}`
/// in every text below `node`.
fn put_in(node: &mut Node, item: &str, value: &Node) {
    let of = |e: &Expr| match e {
        Expr::Name(n) if n == item => value.scalar().map(|_| value),
        Expr::Attr(base, field) if matches!(base.as_ref(), Expr::Name(n) if n == item) => {
            value.get(field)
        }
        _ => None,
    };
    let text = match &mut node.kind {
        Kind::Seq(items) => return items.iter_mut().for_each(|n| put_in(n, item, value)),
        Kind::Map(entries) => {
            return entries.iter_mut().for_each(|(_, v)| put_in(v, item, value));
        }
        Kind::Scalar(s) => &mut s.text,
    };
    // Python writes True for yes and 420 for 0644.
    let written = |n: &Node| match Arg::of(n) {
        Arg::Scalar {
            value: Scalar::Null,
            ..
        } => Some(String::new()),
        a => a.literal_text().map(str::to_owned),
    };
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start..].find("}}") else {
            break;
        };
        let end = start + len + 2;
        let inner = rest[start + 2..end - 2].trim_matches('-').trim();
        let found = jinja::parse(inner).ok();
        let literal = found.as_ref().and_then(of);
        if let Some(whole) = literal.filter(|_| start == 0 && end == text.len()) {
            // The value keeps its type, as a number or a Boolean.
            node.kind = whole.kind.clone();
            return;
        }
        out.push_str(&rest[..start]);
        match literal.and_then(written) {
            Some(t) => out.push_str(&t),
            None => out.push_str(&in_expression(&rest[start..end], item, value)),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    *text = out;
}

/// Puts the literal `value` into the conditions of `node`.
fn in_tests(node: &mut Node, item: &str, value: &Node) {
    match &mut node.kind {
        Kind::Scalar(s) => s.text = in_expression(&s.text, item, value),
        Kind::Seq(items) => items.iter_mut().for_each(|n| in_tests(n, item, value)),
        Kind::Map(_) => {}
    }
}

/// The expression `text` with the literal `value` in the place of `item` and
/// `item.field`. What it cannot write as a literal stays.
fn in_expression(text: &str, item: &str, value: &Node) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let literal = |n: &Node| match Arg::of(n).scalar() {
        Some(Scalar::Str(s)) if !s.contains(['\'', '\\', '\n']) => Some(format!("'{s}'")),
        Some(Scalar::Int(n)) => Some(n.to_string()),
        Some(Scalar::Bool(b)) => Some(b.to_string()),
        _ => None,
    };
    let mut out = String::new();
    let mut quote = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let start = !out.ends_with(|c: char| word(c) || c == '.');
        let after = rest.strip_prefix(item).filter(|r| !r.starts_with(word));
        if let (None, true, Some(after)) = (quote, start, after) {
            let end = |r: &str| r.find(|c: char| !word(c)).unwrap_or(r.len());
            let field = after.strip_prefix('.').map(|r| r.split_at(end(r)));
            let (found, tail) = match field {
                Some((field, tail)) => (value.get(field), tail),
                None => (Some(value), after),
            };
            // A bracket after it takes a part of the value.
            let whole = !tail.starts_with(['.', '[', '(']);
            if let Some(l) = found.filter(|_| whole).and_then(literal) {
                out.push_str(&l);
                rest = tail;
                continue;
            }
        }
        match quote {
            Some(q) if q == c => quote = None,
            None if matches!(c, '\'' | '"') => quote = Some(c),
            _ => {}
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_literal_stands_for_the_item() {
        let value = crate::yaml::parse("{name: a, port: 80, on: true, odd: \"it's\"}\n").unwrap();
        let rows = [
            ("item.name | upper", "'a' | upper"),
            ("item.port > 79 and item.on", "80 > 79 and true"),
            ("x == 'item.name' ~ item.name", "x == 'item.name' ~ 'a'"),
            ("my.item.name ~ items.name", "my.item.name ~ items.name"),
            ("item.none is defined", "item.none is defined"),
            ("item.odd", "item.odd"),
            ("item.name[0]", "item.name[0]"),
        ];
        for (text, want) in rows {
            assert_eq!(in_expression(text, "item", &value), want);
        }
    }

    #[test]
    fn a_source_filter_reads_the_value_before_turning_it_into_text() {
        let fallback = "{{ a | default('other', true) }}";
        for (text, value, want) in [
            (fallback, Scalar::Bool(false), Some("other")),
            (fallback, Scalar::Str("False".into()), Some("False")),
            (fallback, Scalar::Int(0), Some("other")),
            (fallback, Scalar::Float(-0.0), Some("other")),
            (fallback, Scalar::Int(42), Some("42")),
            (
                "{{ a | default('other') }}",
                Scalar::Bool(false),
                Some("False"),
            ),
            ("{{ a | basename }}", Scalar::Bool(false), None),
            (
                "{{ a | default('dir/file', true) | basename }}",
                Scalar::Int(0),
                Some("file"),
            ),
            (
                "{{ a | default('dir/file', true) | basename }}",
                Scalar::Int(1),
                None,
            ),
            (
                "{{ (a ~ '') | default('other', true) }}",
                Scalar::Int(0),
                Some("0"),
            ),
        ] {
            assert_eq!(
                source_name(text, "a", &value).as_deref(),
                want,
                "{text}: {value:?}"
            );
        }
    }

    #[test]
    fn a_name_with_one_variable_is_filled() {
        let rows = [
            ("{{ a }}", "x.j2", Some("x.j2")),
            ("{{ a }}.j2", "x", Some("x.j2")),
            (
                "{{ a | basename }}.j2",
                "/etc/ntp.conf",
                Some("ntp.conf.j2"),
            ),
            ("{{ a | default('b') }}", "x", Some("x")),
            ("{{ a | default('b') }}", "", Some("")),
            ("{{ a | default('b', true) }}", "", Some("b")),
            ("{{ a | default('b', false) }}", "", Some("")),
            ("{{ a | d('b', boolean=true) }}", "", Some("b")),
            ("{{ a | default(boolean=true) }}", "", Some("")),
            (
                "{{ a | default(boolean=true, default_value='b') }}",
                "",
                Some("b"),
            ),
            ("{{ a | basename | default('b', true) }}", "dir/", Some("b")),
            ("{{ a | default('dir/b', true) | basename }}", "", Some("b")),
            ("{{ a | default('b', 'false') }}", "", None),
            ("{{ a | default('b', bogus=true) }}", "x", None),
            ("{{ a | default('b', true, true) }}", "x", None),
            ("{{ a | default('b', default_value='c') }}", "x", None),
            ("{{ a | default('b', false, boolean=true) }}", "x", None),
            (
                "{{ a | default('b', boolean=true, boolean=false) }}",
                "x",
                None,
            ),
            ("{{ a | default(boolean=true, 'b') }}", "x", None),
            ("{{ a | basename('ignored') }}", "dir/x", None),
            ("{{ a | basename(strip=true) }}", "dir/x", None),
            ("{{ 'etc/' ~ a }}", "x", Some("etc/x")),
            ("{{ a | upper }}", "x", None),
        ];
        for (text, value, want) in rows {
            let name = only_name(text);
            assert_eq!(name.is_some(), want.is_some(), "{text}");
            assert_eq!(filled(text, "a", value).as_deref(), want, "{text}");
        }
        let rows = [
            ("a.j2", "a.j2", true),
            ("a.j2", "b.j2", false),
            ("{{ x }}", "etc/a.j2", true),
            ("{{ x }}.j2", "a.j2", true),
            ("{{ x }}.j2", "a.j2.old", false),
            ("a-{{ x }}.conf.j2", "a-Debian.conf.j2", true),
            ("a-{{ x }}.conf.j2", "b-Debian.conf.j2", false),
            ("{{ x }}-{{ y }}.j2", "a-b-c.j2", true),
            ("{{ x }}-{{ y }}.j2", "a.j2", false),
        ];
        for (src, file, want) in rows {
            assert_eq!(can_be(src, file), want, "{src} {file}");
        }
        assert_eq!(only_name("{{ a }}/{{ b }}"), None);
        assert_eq!(only_name("{{ a }}/{{ a }}").as_deref(), Some("a"));
    }
}
