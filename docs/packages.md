# Share a module as a package

Name a package once in the project. Its operations then work like the
operations of a standard package. For example, put the following files in
a new directory.

`lib/package.yaml`

```yaml
package: team/messages
language: 1
constants:
  defaultName: "Ada"
operations:
  greet:
    module: ./greet.rcl
```

`lib/greet.rcl`

```rcl
primary param name: string

output: "Hello, $name!"
```

`main.rcl`

```rcl
import "team/messages"

messages.greet messages.defaultName as greeting

output: greeting.output
```

Run these commands at the root of the project.

```sh
runcil pkg add team/messages --path ./lib
runcil pkg verify
runcil check main.rcl
runcil run main.rcl
```

The program prints `"Hello, Ada!"`. The first command adds a dependency to
`runcil.yaml`, creating the file if needed. The files under `lib` stay
where they are. Edit one and the next check or build reads the new file.
Import `team/messages` to use its exports. You cannot import
`./lib/greet.rcl` directly, even if you have already imported the package.
Files inside `lib` can import helpers from the same package by relative
path. Only list public operations in `package.yaml`.

Relative imports, embedded files and external templates cannot cross the
package boundary in either direction. A symbolic link to an internal file
has the same restriction. If you register a second package inside `lib`,
its files belong to that package. An ordinary directory next to `lib`
keeps its usual relative imports.

## Refer to a package constant

A package publishes named strings under `constants` in `package.yaml`. The
name after the dot is checked at compile time. In the example above,
`messages.defaultName` is the string `"Ada"`. A misspelling such as
`messages.defaultNmae` gives `RCL2001` at the misspelled name.

Use the same notation with a standard package. For example, select APT
explicitly for a Debian host. The comment shows how to check this
example on any development machine without installing a package.

```rcl
# runcil check --os linux example.rcl
import "std/apt"

package "worker":
    manager: apt.manager
```

With `import "std/apt" as deb`, write `deb.manager`. Reading the constant
runs no operation and grants no permission to change held packages or
downgrade them. Keep implementation details in the module's `values`.
Every entry in `constants` is public. Values are literal strings. Quote
text that YAML would otherwise read as a number, a Boolean or null.

## Use a repository

To share the same package with other projects, put the contents of
`lib` at the root of a Git repository and tag a release such as `v1.2.0`.
If the manifest names a version, use the same number in the tag.

In a **different project**, replace the example URL with that repository.

```sh
runcil pkg add team/messages --git https://git.example.org/team/messages --version '^1.2'
```

The range accepts 1.2.0 and later 1.x releases. Use `1.2.0` for exactly
one version. Both `v1.2.0` and `1.2.0` name releases. The
[project specification](https://github.com/rnclang/rnclang/blob/master/spec/project.md)
defines the ranges, manifest keys and file digest.

Every package declares its own dependencies in `package.yaml`. These
use `git` and `version`. Only the project can select a local directory.
All importers must agree on one repository and a compatible version.

Commit `runcil.yaml` and `runcil.lock`. The lock records the selected
version, repository, commit and SHA-256 digest of every fetched package.
Review them before using new dependencies. Only fetch from sources you
trust. For an offline checkout, also commit `.runcil/packages/`.

| Command | What it does |
|---|---|
| `runcil pkg fetch` | Restores missing files at the locked commits and selects releases for new dependencies. |
| `runcil pkg update` | Tries newer compatible versions, including indirect dependencies, and updates the lock. |
| `runcil pkg verify` | Checks the installed files and manifests without running Git. |

Pass `--project-root dir` to select the project explicitly. The default is
the current directory. Use an absolute path for a local Git repository
that must remain accessible from multiple projects.

A check, a run or a build never fetches a project package. A changed
file, even a README, invalidates a fetched package. The diagnostic
`RCL2102` points to the import. Save local edits elsewhere before removing
the damaged package directory and running `runcil pkg fetch` again.
The [toolchain](build.md#the-toolchain) that builds a program has its own
download rules. A compiled program needs neither the package files nor Git.

A package that declares `native` needs explicit approval under
`allow.native` in the project. Otherwise its import reports `RCL2109`.
Approval allows the import. This version implements operations written
as Runcil modules. It cannot link third-party LLVM extensions.
