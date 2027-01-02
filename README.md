<p align="center">
  <a name="runcil"></a>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/runcil-reverse.png">
    <img alt="Runcil" width="216" src=".github/assets/runcil.png">
  </picture>
</p>

<h1 align="center">Runcil CLI and compiler</h1>
<p align="center">Check a scenario, preview the changes, and run it locally or over SSH.</p>

<p align="center">
  <img alt="Runi holds one paw above the gold node between two blue nodes." width="256" src=".github/assets/runi-point.png">
</p>

<p align="center">
  <a href="#install"><strong>Install</strong></a>&nbsp;·
  <a href="#a-first-scenario"><strong>Try&nbsp;it</strong></a>&nbsp;·
  <a href="docs/ansible.md"><strong>Ansible</strong></a>&nbsp;·
  <a href="#all-commands"><strong>Commands</strong></a>
</p>

Runi points to `web01`. What should you see when you log in?
In the [first scenario](#a-first-scenario), `runcil run --dry-run` shows
the greeting as a diff for the local file `motd.txt` without writing it.

Already using Ansible? [Run a supported playbook or role](docs/ansible.md)
directly, or [convert it to Runcil](docs/convert.md) and review the result.

`runcil` runs on Linux and macOS, on x86-64 and ARM64. It uses LLVM to
compile each scenario into a native program. `run` caches the program for
the next run. You can also build a standalone program for any of the four
targets. For example, a Mac can build a static Linux binary without Docker
or a separate cross-compiler.

[The language in short](https://github.com/rnclang/rnclang#the-language-in-short)
walks through the basics of a [Runcil](https://github.com/rnclang/rnclang)
scenario.

## Install

For a [CLI release](https://github.com/rnclang/runcil/releases) tagged
`v<version>`, choose the full archive for your system. Follow the
[installation guide](docs/install.md) to verify it and run a first scenario.
A release tagged `kit-<version>` contains compiler tools only.

To install from source on macOS or Linux, run the
[installer](install-runcil.sh) as your own user:

```sh
curl -fL https://raw.githubusercontent.com/rnclang/runcil/master/install-runcil.sh -o install-runcil.sh
bash install-runcil.sh
export PATH="$HOME/.local/opt/runcil/bin:$PATH"
```

The guide names the packages that the installer needs, and says how to update
and remove it.

## A first scenario

This is [examples/motd.rcl](examples/motd.rcl). It writes the greeting that a
machine shows at the login.

```rcl
## Writes the greeting that a machine shows at the login.

## The name of the machine.
param name: string

## The file that holds the greeting.
param path: string = "motd.txt"

template greeting:
    param name: string

    text: f|
        Welcome to $name.
        Runcil manages this machine.

test "names the machine":
    template: greeting
    input: name: "web01"
    expect: f|
        Welcome to web01.
        Runcil manages this machine.

handler announce:
    message "The greeting has changed"

file path:
    title: "Write the greeting"
    content: render(greeting, name)
    notify: announce
```

### Check

`check` finds errors and runs nothing. No output means no error. With `nam`
in place of `name` in the call of `render`, it says:

```console
$ runcil check motd.rcl
motd.rcl:28:31: error RCL2001: the name nam is not declared
28 |     content: render(greeting, nam)
   |                               ^
```

### Look before you run

A dry run reads what is there and changes nothing. After the progress it
prints a report:

```console
$ runcil run --dry-run motd.rcl --name web01
planned  Write the greeting
The greeting has changed
planned motd.rcl:26:1 file on local: Write the greeting (changed: true)
  --- /dev/null
  +++ motd.txt
  @@ -0,0 +1,2 @@
  +Welcome to web01.
  +Runcil manages this machine.
Dry run: 1 operation planned, 0 steps unknown
Success: 1 ok, 0 changed, 0 skipped, 0 failed, 1 planned, 0 unknown in 0.0s
```

### Run

The first run writes the file. The second one finds nothing to do, and the
handler stays quiet:

```console
$ runcil run motd.rcl --name web01
changed  Write the greeting
The greeting has changed
Success: 1 ok, 1 changed, 0 skipped, 0 failed in 0.0s

$ runcil run motd.rcl --name web01
ok       Write the greeting
Success: 1 ok, 0 changed, 0 skipped, 0 failed in 0.0s
```

Parameters are options of the command line. `runcil run motd.rcl --help`
shows them with their comments. [Run](docs/run.md) describes the build cache,
secrets and argument files. [A machine that follows a repository](docs/pull.md)
shows how a server runs its scenario by itself, with a timer of systemd.

### Run a part of it

As in Ansible, tags select the steps of a run. `@tags` stands before a step or
a group:

```rcl
param release: string

message "Release $release"

@tags(install, config)
file "app.conf":
    title: "Write the configuration"
    content: "release = $release\n"

@tags(never, uninstall)
file "app.conf":
    title: "Remove the configuration"
    state: "absent"
```

```console
$ runcil run app.rcl --release 1.4 --tags config
changed  Write the configuration
Success: 0 ok, 1 changed, 0 skipped, 0 failed in 0.0s
```

The message has no tag, so this run leaves it out. A list with `never` runs
only if `--tags` names one of its tags, here `uninstall`, and a step with
`always` runs with every `--tags`. `--skip-tags` leaves steps out, and
`--list-tags` prints the tags. A tag that the scenario does not
have is an error, so a misspelled one does not go unnoticed. The
[specification](https://github.com/rnclang/rnclang/blob/master/spec/tool.md#tags)
has the rules.

### Build

`build` makes one program for this machine or another one. It takes the same
options:

```console
$ runcil build -o motd-setup --target linux/amd64 motd.rcl
$ scp motd-setup web01:
$ ssh web01 ./motd-setup --name web01 --path /etc/motd
```

[Build](docs/build.md) lists the targets and the options. A scenario can also
become a [library](docs/library.md), which another program runs in its own
process.

### Test, format and lint

`test` runs the tests of templates, `fmt` writes the canonical layout, and
`lint` gives advice. Each takes files and directories, and says nothing when
all is well:

```sh
runcil test .
runcil fmt .
runcil lint .
```

In a CI job, `runcil fmt --check .` prints the files that are not in their
canonical layout and ends with 1.

`lint` leaves your files alone unless you pass `--fix`. Choose the files to
edit, a directory and its subdirectories, or the current directory.

```sh
runcil lint --fix deploy.rcl cleanup.rcl
runcil lint --fix services/
runcil lint --fix
```

The first command fixes just the two named files. Importing another file
does not select it for edits. An excluded file, a converted playbook or a
file that fails the check stays unchanged. If a fix would write through a
symbolic link or change a file with several hard links, the command reports
an error. Each changed file is checked again. `--deny` and rules at level
`error` apply to the remaining findings.

The rule `octal-file-mode` (`RCL7024`) gives advice by default. It recognizes
permission arguments such as `file`'s `mode` and `directory`'s `fullMode`.
For example, `--fix` changes `mode: 493` to `mode: 0o755`, preserving the
value. Decimal `755` means `0o1363`. It includes a special bit, so the rule
asks you to check the permissions and leaves the number unchanged. A
calculation, variable or unrelated argument named `mode` gets no advice.

To require octal notation in CI, set the level in `runcil.yaml`.

```yaml
lint:
  octal-file-mode: error
```

Use `off` to disable the rule. A finding suppressed by
`@nolint(octal-file-mode)[mode]: "The protocol gives decimal values"`
on an invocation gets no fix either.

When replacing a source file, `fmt` keeps its owner, group, permissions
and access control list. It copies user extended attributes on Linux
and uses the system copy operation for extended attributes on macOS.
If copying this metadata fails, the original stays in place. Linux
security labels and capabilities are outside this guarantee. A file
with several hard links is updated in place so every name stays valid.

### Many machines

An inventory names the hosts. A parameter takes its value from the command
line, or from the `vars` of the host:

```yaml
# hosts.yaml
hosts:
  web01: {address: 10.0.0.11, groups: [web], vars: {name: web01}}
  web02: {address: 10.0.0.12, groups: [web], vars: {name: web02}}
```

```sh
runcil run --inventory hosts.yaml --limit web --become motd.rcl --path /etc/motd
```

By default the run checks SSH on every selected host before starting any
scenario. Use [`--connect lazy`](docs/run.md#when-to-connect-to-an-inventory-host)
if a local step must prepare the host before SSH is available.
The [specification](https://github.com/rnclang/rnclang/blob/master/spec/inventory.md)
describes the file and the options.

## All commands

`runcil <command> --help` prints the options.

| Command | What it does |
|---|---|
| `check` | Finds errors in scenarios |
| `fmt` | Writes the canonical layout, or shows what differs from it |
| `lint` | Checks and gives [advice](https://github.com/rnclang/rnclang/blob/master/spec/language.md#407-the-lint-rules) |
| `test` | Runs the tests of templates |
| `run` | Runs a scenario. See [Run](docs/run.md) |
| `build` | Builds a program, or a [library](docs/library.md). See [Build](docs/build.md) |
| `attach`, `cancel` | Shows a run that `run --remote` started on another machine, or asks it to end |
| `history` | Lists the records of earlier runs and shows one of them |
| `doc` | Writes a reference of the parameters in Markdown, JSON or HTML. See [Reference](docs/doc.md) |
| `convert` | Turns Ansible playbooks into scenarios. See [Convert](docs/convert.md). `run` also takes a [playbook or a role as it is](docs/ansible.md), and a scenario can import a role |
| `cache` | Shows, trims or empties the build cache |
| `toolchain` | Shows, fetches and checks the parts that a build needs. See [Build](docs/build.md#the-toolchain) |
| `licenses` | Prints the license notices of a built program |
| `version` | Prints the versions of `runcil` and of the language |

## The language

| Guide | What it covers |
|---|---|
| [Tour](https://github.com/rnclang/rnclang#the-language-in-short) | Steps, parameters, groups, types, modules, secrets and sessions, each with an example |
| [Language](https://github.com/rnclang/rnclang/blob/master/spec/language.md) | The full description |
| [Project packages](docs/packages.md) | Share modules from a directory or a Git repository and verify their files offline |
| [Operations](https://github.com/rnclang/rnclang/blob/master/spec/operations.md) | Files, packages, services, processes and users |
| [Standard packages](https://github.com/rnclang/rnclang/blob/master/spec/std.md) | APT and YUM repositories, systemd units, SSH keys |
| [The command](https://github.com/rnclang/rnclang/blob/master/spec/tool.md) | Options, exit statuses, dry runs, tags and the record of a run |

[examples/](examples) has more scenarios: a
[module with a handler](examples/steps/README.md), a
[package repository](examples/packages/README.md) and ways to
[read a JSON document](examples/releases/README.md).

## About this repository

`runcil` is written in Rust. [AGENTS.md](AGENTS.md) has the rules for a
change, and [Conformance](docs/conformance.md) describes the tests that the
language brings.

Three repositories make up the core of Runcil.

- [rnclang/rnclang](https://github.com/rnclang/rnclang): the specification of the language.
- [rnclang/runcil](https://github.com/rnclang/runcil): the `runcil` command.
- [rnclang/runtime](https://github.com/rnclang/runtime): the runtime that every built program
  contains.

`runcil` replaces [godexer](https://github.com/go-extras/godexer), which stays
as the working implementation in Go. It reads neither the scenarios of godexer
nor its YAML form.
