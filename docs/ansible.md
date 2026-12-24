# Using roles of Ansible without conversion

A scenario can import a role of Ansible, or a file of tasks, as it is. Runcil
reads the YAML when it builds the program, and writes no `.rcl` file. It needs
neither Ansible nor Python. The rules are in `spec/tool.md`, section "Files of
Ansible in an import".

```text
import "./roles/web" as web
import "./tasks/backup.yml"

param port: int = 8080

web:
    web_port: port

backup:
    backup_dir: "/srv/backup"
```

- The path of a role is a directory with `tasks/main.yml`. The path of a file of
  tasks ends with `.yml` or `.yaml`. A playbook cannot be imported, because its
  plays have hosts of their own.
- The import means the module that `runcil convert` writes for the same path
  ([Convert](convert.md)). The defaults of a role are parameters with defaults,
  and a variable that the tasks read and nothing sets is a parameter without one.
- Everything that works for a module works here: a session for the whole role,
  `when`, `--dry-run`, `--tags`, `runcil test`, `runcil doc` and the record of a
  run.
- Errors, events and the record name the file of Ansible and its line, not the
  module.

## What cannot be converted

A task that has no form in Runcil is an error of the check, at its line. The
check reports all of them together, and nothing runs:

```text
roles/web/tasks/main.yml:12:1: error RCL2110: not converted: the module ufw is not in the basic subset
12 | - ufw: {rule: allow, port: "80"}
   | ^
```

If the scenario never reaches these tasks, for example because they are for
another system, accept the file in `runcil.yaml`:

```yaml
language: 1
ansible:
  accept:
    - roles/web/tasks/main.yml
```

The task is then a step that fails with the reason. A run that reaches it stops
there, also inside of a `block` with `rescue`. An entry that is no longer needed is an error, so the list does not
grow old.

## What to read before the first run

The converter has notes about places where Runcil can behave differently from
Ansible. `run` and `check` say how many there are, and `runcil lint` shows them:

```text
roles/web/tasks/main.yml:7: note: if dest is a symbolic link, the step writes the file behind it, and Ansible replaces the link: so does every get_url, and every copy and template without follow: yes
```

Read them and use `--dry-run` before you run a role on machines that matter. A
new version of Runcil can convert a task that the old one reported, or change
the name of a parameter. `runcil check` in CI finds such a change.

To change the role itself, or to stop depending on the converter, run `runcil
convert roles/web -o modules/web` once and import the result.

## Limits

- All files have to be below the root of the project, also those behind links,
  and they count toward its limits of size.
- A role that needs other roles finds them in the same directory of roles.
- `runcil fmt` leaves the YAML files alone, and `runcil test` takes no tests from
  them.
