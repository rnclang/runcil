//! What Ansible reads before a play starts: the roles that `import_role` brings
//! in from inside other roles, and the handlers of each call. A notification
//! finds those of the last call in this order, and they run only where the
//! conditions around that call hold.

use super::*;

/// More calls than this are not followed: a play has a few dozen.
const CALLS: usize = 2_000;

/// A call of a role with handlers.
struct Load {
    role: PathBuf,
    name: String,
    /// The conditions of the call and of everything around it.
    conditions: Vec<String>,
    line: usize,
}

/// A place from which roles are called.
#[derive(Clone)]
struct Around {
    conditions: Vec<String>,
    /// The line in the play that leads here.
    line: Option<usize>,
    /// Where the caller finds roles.
    dirs: Vec<PathBuf>,
    /// The directory `tasks` of the role that the tasks belong to.
    tasks: Option<PathBuf>,
    /// An `import_role` brings it, and one in a role.
    imported: bool,
    inside: bool,
    /// The import has `public: false`, so the play does not get its variables.
    hidden: bool,
}

#[derive(Default)]
struct Reader {
    /// The roles and the files of tasks that were read, and those that are
    /// being followed.
    roles: HashMap<PathBuf, Option<Rc<Role>>>,
    files: HashMap<PathBuf, Option<Rc<(Input, Node)>>>,
    open: Vec<PathBuf>,
    /// The roles of `import_role` in another role, and whether the play does
    /// not get their variables.
    inside: Vec<(Rc<Role>, bool)>,
    /// The handlers of `roles`, and those of `import_role`, which Ansible adds
    /// after them.
    listed: Vec<Load>,
    imported: Vec<Load>,
    calls: usize,
}

impl Around {
    /// The same place inside of `node`, which can have a condition.
    fn within(&self, node: &Node) -> Around {
        let own = node.get("when").map(value_shape);
        let mut inner = self.clone();
        inner.conditions.extend(own);
        inner.line = self.line.or(Some(node.line));
        inner
    }
}

impl Play<'_> {
    /// The roles that the roles of the play import, in every depth.
    pub(super) fn imported_inside(&mut self, node: &Node) -> Vec<Rc<Role>> {
        let reader = self.read_ahead(node);
        let inside = reader.inside.into_iter().filter(|(_, hidden)| !hidden);
        inside.map(|(role, _)| role).collect()
    }

    /// Reports a role whose handler a task has notified, if the last call of the
    /// role has a condition that another one has not: Ansible can skip the
    /// handler. Conversion reads the calls in the order of the tasks and finds
    /// the other cases.
    pub(crate) fn report_skipped(&mut self, node: &Node) {
        let project = self.project;
        let reader = project.aside(|| self.read_ahead(node));
        let all: Vec<Load> = reader.listed.into_iter().chain(reader.imported).collect();
        let mut last: BTreeMap<&Path, &Load> = BTreeMap::new();
        for load in &all {
            last.insert(&load.role, load);
        }
        for (role, last) in last {
            let other = |load: &Load| load.role == role && load.conditions != last.conditions;
            if last.conditions.is_empty()
                || !all.iter().any(other)
                || !self.st.role_handlers.notifies(role)
            {
                continue;
            }
            let text = format!(
                "the condition on the role {} can replace a handler notified by another call, because Ansible reads this call last: give the calls the same condition or put the handler in the play",
                last.name
            );
            self.report(last.line, text);
        }
    }

    /// Follows everything that Ansible reads before the play `node` starts.
    fn read_ahead(&mut self, node: &Node) -> Reader {
        let mut reader = Reader::default();
        let around = Around {
            conditions: Vec::new(),
            line: None,
            dirs: self.role_dirs.clone(),
            tasks: None,
            imported: false,
            inside: false,
            hidden: false,
        };
        for entry in node.get("roles").and_then(Node::items).unwrap_or_default() {
            self.follow_entry(entry, &around, false, &mut reader);
        }
        let input = self.input.clone();
        // Ansible reads the sections in this order.
        for key in ["pre_tasks", "post_tasks", "tasks"] {
            if let Some(list) = node.get(key) {
                self.follow_tasks(list, &input, &around, &mut reader);
            }
        }
        reader
    }

    /// Whether the tasks of the role in `dir`, or of a role on which it
    /// depends, import another one.
    pub(super) fn imports_role(&mut self, name: &str, dir: &Path) -> bool {
        let project = self.project;
        let mut reader = Reader::default();
        project.aside(|| {
            if let Some(role) = Role::load(project, name, dir) {
                let around = Around {
                    conditions: Vec::new(),
                    line: None,
                    dirs: Vec::new(),
                    tasks: None,
                    imported: false,
                    inside: false,
                    hidden: false,
                };
                self.follow_role(&role, &around, &mut reader);
            }
        });
        !reader.inside.is_empty()
    }

    /// Follows an entry of `roles` or of `dependencies`.
    fn follow_entry(&mut self, entry: &Node, around: &Around, needed: bool, reader: &mut Reader) {
        for name in role_names(std::slice::from_ref(entry)) {
            let call = RoleCall {
                needed,
                ..RoleCall::main(name)
            };
            self.follow_call(&call, &around.within(entry), reader);
        }
    }

    fn follow_call(&mut self, call: &RoleCall, around: &Around, reader: &mut Reader) {
        let book = self.outer.sources.book.clone();
        let Ok(dir) = find_role(&call.name, &around.dirs, book.as_deref(), call.needed, "") else {
            return;
        };
        let entry = call.selector.as_ref().map(|arg| task_entry(&dir, arg));
        let Ok(entry) = entry.transpose() else {
            return;
        };
        let id = key(entry.as_deref().unwrap_or(&dir));
        reader.calls += 1;
        if reader.calls > CALLS || reader.open.contains(&id) {
            return;
        }
        let project = self.project;
        let role = reader.roles.entry(id.clone()).or_insert_with(|| {
            Role::load_from(project, &call.name, &dir, entry.as_deref()).map(Rc::new)
        });
        let Some(role) = role.clone() else {
            return;
        };
        if around.inside {
            reader.inside.push((Rc::clone(&role), around.hidden));
        }
        reader.open.push(id);
        self.follow_role(&role, around, reader);
        reader.open.pop();
        let handlers = role.handlers.as_ref().and_then(|(_, list)| list.items());
        if handlers.is_some_and(|list| !list.is_empty()) {
            let load = Load {
                role: key(&role.dir),
                name: role.name.clone(),
                conditions: around.conditions.clone(),
                line: around.line.unwrap_or(1),
            };
            match around.imported {
                true => reader.imported.push(load),
                false => reader.listed.push(load),
            }
        }
    }

    /// Follows the dependencies and the tasks of a role.
    fn follow_role(&mut self, role: &Role, around: &Around, reader: &mut Reader) {
        let around = Around {
            dirs: dirs_of(&role.dir),
            tasks: Some(role.dir.join("tasks")),
            ..around.clone()
        };
        if let Some((_, meta)) = &role.meta {
            let list = meta.get("dependencies").and_then(Node::items);
            for entry in list.unwrap_or_default() {
                self.follow_entry(entry, &around, true, reader);
            }
        }
        if let Some((input, list)) = &role.tasks {
            self.follow_tasks(list, input, &around, reader);
        }
    }

    /// Follows the imports in a list of tasks.
    fn follow_tasks(&mut self, list: &Node, input: &Input, around: &Around, reader: &mut Reader) {
        for task in list.items().unwrap_or_default() {
            let around = &around.within(task);
            for part in ["block", "rescue", "always"] {
                if let Some(list) = task.get(part) {
                    self.follow_tasks(list, input, around, reader);
                }
            }
            if let Some(call) = imported_role(task) {
                let inner = Around {
                    imported: true,
                    inside: around.inside || around.tasks.is_some(),
                    hidden: hides(task),
                    ..around.clone()
                };
                self.follow_call(&call, &inner, reader);
            }
            let Some(name) = imported_file(task) else {
                continue;
            };
            let path = match &around.tasks {
                Some(tasks) => (Path::new(&*input.path).parent().into_iter())
                    .chain([tasks.as_path()])
                    .map(|dir| dir.join(name))
                    .find(|path| disk::is_file(path)),
                None => self.reading(input, |p| p.find_tasks(name)),
            };
            let Some(path) = path.filter(|path| !reader.open.contains(path)) else {
                continue;
            };
            let project = self.project;
            let file = reader.files.entry(path.clone());
            let file = file.or_insert_with(|| project.load(&path).map(Rc::new));
            if let Some(file) = file.clone() {
                reader.open.push(path);
                self.follow_tasks(&file.1, &file.0, around, reader);
                reader.open.pop();
            }
        }
    }
}
