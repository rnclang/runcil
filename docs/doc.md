# The reference of a scenario

`runcil doc` writes the public interface of scenarios as Markdown, JSON or
one HTML page.

Use whole lines that start with `##` to describe a file or declaration.
Leave a blank line after the file description unless it ends the file.
For a parameter, a secret, a required session, a template, a handler or a
declared operation, put the comment immediately above it at the same
indentation.
If the declaration has annotations, put the comment above the first one.
`runcil fmt` keeps unrelated descriptions separate when it aligns a block.

```rcl
## Report the release directory.

## Directory that holds releases.
param dir: string = "/srv/releases"

output: dir
```

Save the example as `release.rcl`. Write Markdown to standard output,
create a new file, or pass JSON to a tool that reads the public interface.

```sh
runcil doc release.rcl
runcil doc -o reference.md release.rcl
runcil doc --format html -o reference.html release.rcl
runcil doc --format json --show-defaults release.rcl
```

The command checks every selected file and its imports first. It needs no
kit, pack or scenario arguments. It never runs the scenario or its tests.
A reference lists the parameters, output type, direct imports, declared
operations and public template signatures. A template used through two
aliases appears once.
See the [example with an imported template](design/doc/project/reference.md)
and its [version 1 JSON](design/doc/project/reference.json).

When a caller must supply a secret or a session in `using`, the reference
lists its name, type and any documentation next to the scenario or
declared operation that requires it. For example, `session backup: host`
requires the caller to bind `backup`. A session configured in a `sessions`
block needs no binding. In JSON, `secrets` and `sessions` appear only
when nonempty. Neither secret values nor session settings appear, even
with `--show-defaults`. Review the names and comments before sharing.

Each scenario and declared operation lists the handlers it can run at
its end or pass to its caller. For example, if a call defers a database
reload with `deferHandlers: true`, the reload appears before the caller's
own handlers. The list follows nested calls and groups that pass handlers
on. It skips handlers that run inside a child scope. Review comments in
those imported files before sharing a reference.

The list includes every branch of a `match`. It shows each declaration
at its first occurrence, even if a run can invoke it several times or
skip it entirely. Two groups can declare handlers with the same name.
In JSON the optional `handlers` array gives the defining `path`, the
`name` and any `doc` for each one.

Choose `--format html` for a single offline page. The contents link to
files, operations and template signatures. The first link lets keyboard users skip
the contents and go straight to the reference. The page uses local fonts
and needs no scripts or network connections.

Review your comments before sharing a page. Defaults appear as hidden.
`--show-defaults` publishes single-line scalar literals on the parameters
of scenarios and of declared operations. Computed defaults, template
defaults and the contents of embedded files stay private.

With no paths, `doc` selects the current directory. Directories select
regular `.rcl` files recursively. Use `--project-root DIR` if entries in
different directories need one common root. The size options of `check`
apply. An existing output path is an error. Use `-o -` for standard
output. Input and output errors exit with 2. Source errors exit with 3.
Name a repeated record if describing its fields would expand one output
type beyond 1 MiB or 128 levels. The command stops before publishing it.

The [design of `runcil doc`](design/doc/README.md) compares the three
formats for two working scenarios.
