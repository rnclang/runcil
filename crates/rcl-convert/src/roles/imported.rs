//! The roles that `import_role` brings into a play from inside other roles.

use super::*;

/// More calls than this are not followed: a play has a few dozen.
const CALLS: usize = 2_000;

/// A place from which roles are called.
#[derive(Clone)]
struct Around {
    /// Where the caller finds roles.
    dirs: Vec<PathBuf>,
    /// The directory `tasks` of the role that the tasks belong to.
    tasks: Option<PathBuf>,
    /// An `import_role` in a role brings it.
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
    calls: usize,
}

impl Play<'_> {
    /// The roles that the roles of the play import, in every depth.
    pub(super) fn imported_inside(&mut self, node: &Node) -> Vec<Rc<Role>> {
        let mut reader = Reader::default();
        let around = Around {
            dirs: self.role_dirs.clone(),
            tasks: None,
            inside: false,
            hidden: false,
        };
        for entry in node.get("roles").and_then(Node::items).unwrap_or_default() {
            self.follow_entry(entry, &around, false, &mut reader);
        }
        let input = self.input.clone();
        for key in ["pre_tasks", "post_tasks", "tasks"] {
            if let Some(list) = node.get(key) {
                self.follow_tasks(list, &input, &around, &mut reader);
            }
        }
        let inside = reader.inside.into_iter().filter(|(_, hidden)| !hidden);
        inside.map(|(role, _)| role).collect()
    }

    /// Whether the tasks of the role in `dir`, or of a role on which it
    /// depends, import another one.
    pub(super) fn imports_role(&mut self, name: &str, dir: &Path) -> bool {
        let project = self.project;
        let mut reader = Reader::default();
        project.aside(|| {
            if let Some(role) = Role::load(project, name, dir) {
                self.follow_role(&role, false, false, &mut reader);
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
            self.follow_call(&call, around, reader);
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
        self.follow_role(&role, around.inside, around.hidden, reader);
        reader.open.pop();
    }

    /// Follows the dependencies and the tasks of a role.
    fn follow_role(&mut self, role: &Role, inside: bool, hidden: bool, reader: &mut Reader) {
        let around = Around {
            dirs: dirs_of(&role.dir),
            tasks: Some(role.dir.join("tasks")),
            inside,
            hidden,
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
            for part in ["block", "rescue", "always"] {
                if let Some(list) = task.get(part) {
                    self.follow_tasks(list, input, around, reader);
                }
            }
            if let Some(call) = imported_role(task) {
                let inner = Around {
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
