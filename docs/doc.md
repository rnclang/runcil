# The reference of a scenario

`runcil doc` writes the public interface of scenarios as Markdown, JSON or
one HTML page.

Use whole lines that start with `##` to describe a file or declaration.
Leave a blank line after the file description unless it ends the file.
For a parameter, a template or an operation that the file declares, put
the comment immediately above it at the same indentation.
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
