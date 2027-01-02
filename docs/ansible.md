# Using playbooks and roles of Ansible without conversion

See [Linux deployment acceptance](deployments.md) for how complete deployments are checked across hosts.

A scenario can import a role of Ansible, or a file of tasks, as it is. `runcil
run` can also start a playbook, a role or a file of tasks: see "Running a
playbook". Runcil reads the YAML when it builds the program, and writes no `.rcl`
file. It needs neither Ansible nor Python. The rules are in `spec/tool.md`, sections "Files of
Ansible in an import" and "Files of Ansible as the entry".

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

## Running a playbook

```text
runcil run site.yml --web-port 8080
runcil run roles/web --dry-run
runcil check site.yml
```

`run`, `build`, `check`, `lint` and `doc` take a playbook, a role or a file of
tasks as the scenario. Its variables that nothing sets are options, as `runcil
doc site.yml` shows, and `web_port` is the option `--web-port`.

- **Several plays** run in their order, with those of each `import_playbook`.
  The next play starts only if no host failed. Over an inventory,
  `--max-failures n` lets the run go on while fewer than `n` hosts have failed:
  a failed host is left out of the later plays, as with Ansible. A number above
  that of the hosts never stops the others. The run still fails at its end, and
  its list of the hosts names the failed ones. The options are those of
  all plays, and `--tags` selects in each of them. No value goes from one play to
  the next: a play that reads a variable which a task of an earlier play sets is
  an error. Set it in the later play too, without a condition and before the
  first task that reads it. An imported playbook in another directory cannot have
  its own `group_vars` or `host_vars`.
- **The machine.** Without `--inventory`, `run` performs only a play for
  `localhost` or with `connection: local`. It refuses a play for other hosts, so
  that a playbook for servers does not change your own machine. `check`, `lint`,
  `doc` and `build` take every play. A built program works on the machine where it
  runs.
- **Variables.** For a local play, `run` reads `host_vars/localhost` and
  `group_vars/all` next to the playbook, as Ansible does. With `hosts:
  127.0.0.1`, the file is `host_vars/127.0.0.1`. An option of the command line
  wins over them. The other commands do not read them, and a note says so.
- A play with `connection: local` for hosts of other names has only the
  variables of `group_vars/all`. If there is a file for a name in its `hosts`,
  the run is an error, because Ansible reads that file.
- **Roles and files of tasks** name no hosts. They run on this machine, or with
  `--inventory` on all hosts of the inventory.
- A directory that is a role is one scenario. In every other directory the
  commands look only for files that end with `.rcl`.
- `ansible.cfg` and the environment variables of Ansible have no effect.

## Running over the hosts of an inventory

```text
runcil run --inventory hosts site.yml
runcil run --inventory hosts --limit web1 --ask-become-password site.yml
runcil run --inventory hosts.yaml --dry-run site.yml
```

`--inventory` takes an inventory of Ansible, in the INI or the YAML form, or an
inventory file of Runcil. The options of a run over hosts stand before the path,
those of the playbook after it.

- **When to connect.** A remote play opens SSH on first use. Gathering
  facts counts as a remote operation, even when no expression reads the
  result. With `gather_facts: false` a task delegated to `localhost` can
  prepare the server before the first remote operation. If all the work
  is local the run needs no SSH connection. A later connection failure
  leaves earlier work in place. To check the selected servers in advance,
  use `--connect eager` for a play run by the inventory wrapper.
  A [serial play](convert.md#batches-and-host-order) takes an `Inventory`
  parameter and manages its own sessions. It rejects `--connect`.
  An explicit [project
  setting](run.md#when-to-connect-to-an-inventory-host) also takes
  precedence over the wrapper's playbook default.
- **Which form it is.** A file is an inventory of Ansible if its name does not
  end with `.yml`, `.yaml` or `.json`, or if it is a mapping of groups. A file
  with the key `hosts` at its top, and standard input, are of Runcil.
- **Variables.** With an inventory of Ansible, the run reads `group_vars` and
  `host_vars` next to the inventory and next to the playbook. An error about a
  value names the file and the line where it stands. An inventory file of Runcil
  has all its variables in itself, so a playbook with one of these directories
  next to it does not run with it.
- **Text or number.** On the line of a host in an INI file, Ansible reads
  `port="8080"` as the number 8080. If the parameter is a text, write
  `port='"8080"'`.
- **User.** For SSH, `--user` wins over `ansible_user` of a host. With Ansible,
  the variable wins over `-u`. A task that reads `ansible_user` or
  `ansible_ssh_user` still gets [the login of the host](convert.md#the-login-of-a-host)
  from the inventory. Without it, use a default or test that the value is defined.
- **Hosts.** `hosts` of the play can have names of hosts and groups, `all`,
  `!name` and `&name`, with a comma or a colon between them. `--limit` selects
  from the hosts of the play. A pattern such as `web*` or `web[0]` is an error. A
  name that the inventory does not have gives a message, and the run goes on.
- **Several plays** are one run with one list of the hosts. The check comes once,
  before the first play, and finds a value that the last play misses. A host has
  one outcome for all its plays.
- **A play for this machine** among others runs on the host `localhost`, also if
  the inventory does not name it. `--limit web` leaves it out, as in Ansible, and
  `--limit web,localhost` does not.
- **Vault.** Nothing decrypts a value under `!vault`. It is a secret of the
  scenario, with one value for all hosts: give it with `--secret-file` or another
  option of [Run](run.md). For a file that is under a vault as a whole, name a
  copy in plain text.
- **What the inventory cannot say.** Except for [one explicitly local
  host](#one-host-on-this-computer), `ansible_connection` and other variables
  without a form in Runcil are errors with their line. Accept the inventory in
  `runcil.yaml` if they do not matter, as in the next section. Every run then
  prints what it leaves out.
- A program that writes an inventory, and a directory of inventories, are errors.

A task with `become: true` works through `sudo` in the session of its host, and
the run needs no `--become` for it. If `sudo` asks for a password, use
`--ask-become-password`. The whole session of a host then works through `sudo`,
so every task has to have `become: true`, its own or that of the play. The run
names the tasks without it and starts nothing. With `--become`, it refuses a task
that would work as another user than with Ansible: one with `become: false`, with
only `become_user`, or one that works on this machine and has no `become`.

`ansible_become`, `ansible_become_user` and passwords in an inventory are errors,
unless the options say the same for all hosts: `--become`, `--become-user`,
`--ask-password`, `--ask-become-password` and `--identity-file`.
`ansible_become_user` is also an error if a task has `become_user` with another
user, because the variable wins with Ansible.

### One host on this computer

Use `--allow-local-inventory` when a play names one host and the inventory
explicitly selects the local connection. The flag authorizes tasks to run on
the computer that starts Runcil. Review the play and its public arguments
first. The inventory alone cannot grant this permission.

```sh
runcil run --allow-local-inventory --inventory hosts.yml site.yml --dry-run
```

Put both options before the playbook. The inventory must have exactly one
host with `ansible_connection: local`. The play can select the host by name,
a group that contains it or `all`. Runcil supplies the public values the
play uses with their original types. It runs once without opening an SSH
connection to that host.

Use a single play. A remote destination, a nonlocal connection, another
inventory or an argument file, `--limit`, `--forks` and `--max-failures`
are errors. To use a SOPS file as well, grant that permission separately
with [`--sops-file`](run.md#one-encrypted-file).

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
there, also inside of a `block` with `rescue`.

An entry that is no longer needed is an error, so the list does not grow old. For
a file that is itself the scenario it is none: a run reads the variables of the
hosts, and a check does not, so they can need different entries.

## What to read before the first run

The converter has notes about places where Runcil can behave differently from
Ansible. `run` and `check` say how many there are, and `runcil lint` shows them.
Notes about the variables of the hosts are shown by `run` itself, which is the
only command that reads them:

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
