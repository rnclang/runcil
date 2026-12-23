# runcil

`runcil` checks, formats, lints, runs and builds [Runcil](https://github.com/rnclang/rnclang)
scenarios. It compiles a `.rcl` scenario to LLVM, links it with the
[Runcil runtime](https://github.com/rnclang/runtime), and produces one
executable. Linux programs are static. On macOS they use the system library.

The first working subset supports parameters, values, messages, commands,
guards and an output.

## Install

[Install Runcil](docs/install.md) on macOS or Linux from the full archive of
a [release](https://github.com/rnclang/runcil/releases). It holds everything
that runs and builds need. Until the first release is there, the
[installer](install-runcil.sh) builds the compiler, host kit and native
runtime pack from source for your user. Use `--linux-amd64` to add a Linux
x86-64 cross build.

## Run a scenario

The [greeting example](examples/hello.rcl) takes a name, prints a greeting
and runs `echo` if the name is present. With `runcil` on your path, try it
from the root of this repository.

```sh
runcil fmt --check examples/hello.rcl
runcil check examples/hello.rcl
runcil run examples/hello.rcl --name World
runcil build -o hello examples/hello.rcl
./hello --name=
runcil build --target linux/arm64 -o hello-arm64 examples/hello.rcl
```

The greeting and progress go to standard error. Standard output holds
the result as JSON, `"success"` for World and `"skipped"` for an empty
name. [Run](docs/run.md) explains the cache and [Build](docs/build.md)
lists the targets and offline options.

CI builds the [full archive layout](tests/prepare-archive.sh) with
verified local packs and a host kit. The [offline check](tests/check-archive.sh)
puts only the commands used by the examples on their path. It checks both
link modes, a second run from the cache and a program for another CPU.

## Format a scenario

Both commands below pass `runcil fmt --check`. The formatter keeps the
layout you chose for each step, a `values` block and its nested fields.

```rcl
exec "git status", readOnly: true
exec "git status":
    readOnly: true
```

On the line of the head, a comma before a property is optional, and a
space must separate a property without one from the token before it.
The formatter writes one space after a bare operation name and a comma
and a space before every other property, so
`deploy server release: tag` becomes `deploy server, release: tag`.
A colon after the head opens a block and must end the line.

A compact form expands when an entry needs its own block, the line
has more than three entries or it exceeds 100 columns after formatting.
Indentation and trailing comments count. The formatter keeps explicit
dotted keys, titles and aliases in place. The
[layout example](fuzz/seeds/layout.rcl) uses both styles in one file.

## Lint a scenario

`runcil lint` checks each file like `runcil check` and then prints the
advice of the lint rules on standard error. The advice names its code and
its rule. Among other advice, this file gets that of `shell-in-exec` and
of `needless-shell`:

```rcl
exec ["sh", "-c", "make"]
sh "make install"
```

`exec` with `sh -c` is a script that `sh` can run, and `sh "make install"`
needs no shell: `exec "make install"` does the same. Both steps also get
the advice of `missing-title` and of `unconditional-process`: they can
change a machine, have no title, and say nothing about a second run.

If the check fails, `lint` prints the errors and only the advice of the
rules that need the syntax: `shell-in-exec`, `needless-shell`,
`process-for-operation`, `attempts-without-delay`, `camel-case` and
`suspicious-read-only`. The
rules that need the check are `missing-title`, `unused`,
`ignored-failure`, `untrimmed-stdout`, `short-form`, `constant-guard`,
`exposed-secret`, `local-in-group`, `deprecated`, `unconditional-process`,
`misleading-type-reference` and `hides-prelude-name`.

`suspicious-read-only` compares a declaration of `readOnly` with the
command: `exec.read`, `readOnly: true` of the step or of `defaults`, and
`probe`. It knows the actions of some programs that change a machine,
such as `git commit` and `systemctl restart`:

```rcl
exec.read "systemctl restart web"
```

The rule reads the words of the command and never runs it. It gives no
advice for a word with an insertion, an option such as `git -C dir
commit` before the action, `--dry-run` or `--simulate`, or a script of
`sh`. Its advice names the program and the action, and no other word of
the command.

The section `lint` of `runcil.yaml` at the root of the project gives a
rule the level `off`, `advice` (the default) or `error`. A rule at the
level `error` reports its advice as errors.

```yaml
language: 1

lint:
  camel-case: error
  unused-nolint: off
```

`lint` exits with 0, or with 1 if a rule at the level `error` reported
advice or if `--deny` is given and there was advice. A name that no rule
has and a level that does not exist are errors of the project: `lint`
prints them with their place in `runcil.yaml` and exits with 2. A failed
check exits with 3.

## Infer parameter types from defaults

A default can supply the type. Save this as `ports.rcl`.

```rcl
param port = 8080
param next = port + 1

output: [port, next]
```

`runcil run ports.rcl --port 9000` prints `[9000,9001]`. Both options
accept integers. Pass `--next` to skip its calculation. The same rule
applies inside `params`, to a primary parameter and to template inputs.

Write a type for a required parameter (`param host: string`), a wider
type (`param ratio: float = 1`) or a default that needs context
(`param hosts: list[string] = []` or `param proxy: string? = null`).

## Pass lists and maps to a scenario

Use `primary` for the parameter that takes positional arguments. For
example, save this scenario as `hosts.rcl`.

```rcl
params:
    ## Hosts to deploy to.
    primary hosts: list[string]
    label: map[string]

output: args
```

```sh
runcil run hosts.rcl web01 web02 --label env=prod --label tier=web
```

The program prints `{"hosts":["web01","web02"],"label":{"env":"prod","tier":"web"}}`.
You can also pass `--hosts web01 --hosts web02` in place of the positional
arguments. Each key can appear once. Options replace whole collections
from `--args-file`. Use the file for nested collections.

The program's `--help` shows each parameter's type, documentation and
default expression as written, including parentheses and named arguments.
It shows the type and the documentation of each secret.

## Mark a parameter of a module

A marker before the name lets an invocation of the module write one more
form of the argument: `single` takes one element for a list, `command`
takes a string literal as the words of a command line, and `utf8` takes a
string as its UTF-8 bytes.

```rcl
primary param single packages: list[string]
param command validate: list[string] = []
param utf8 config: bytes? = null
```

`check` reports a marker before a parameter of another type (`RCL2301`),
`fmt` keeps it, and `doc` shows it as `marker`. The command line and the
argument file read the value by its type, with or without a marker.
runcil does not check invocations of modules yet, so the other forms
take effect once it does.

## Read a map entry

For a literal key, `labels.region` and `labels["region"]` read the same
entry. A presence test on either spelling guards the other. Use brackets
to compute a key or include punctuation in its name.

```rcl
param labels: map[string]
param region: string

output:
    literal: labels.region ?? "unknown"
    computed: labels[region] ?? "unknown"
    dotted: labels["app.name"] ?? "unknown"
```

With `--labels region=west --labels zone=north --region zone`, the result
is `{"literal":"west","computed":"north","dotted":"unknown"}`.
A missing entry needs a guard or a fallback when a value is required.

## Check a repeated step

`runcil check` accepts one name for the element or two for the index
and element. For a map the first name holds the key. A guard can use
either name, even when it comes before `each`.

```rcl
param notes: list[string?]

exec ["echo", note] as batch:
    when: note has value
    each: index, note in notes
    output: "$index: $(result.text)"

output: batch.items
```

Inside the step, `result` belongs to the current iteration. Outside it,
`batch.items` holds the successful outputs and `batch.iterations` holds
all reached results, including skips. Without an output the step has no
`items` field. Native execution of repeated steps is still in development.
Use `collect` for a collection built from expressions.

## Share arguments between steps

Use `defaults for` before the first step to set the same argument for
several invocations. Each invocation can replace a whole argument,
including an environment map.

```rcl
param who: string

defaults for exec: cmd: ["echo", who], readOnly: true

exec as inherited
exec ["echo", "override"] as custom
exec as again

output: [inherited.text, custom.text, again.text]
```

With `--who hello`, the result is `["hello","override","hello"]`.
Runcil checks defaults where they are declared and evaluates them
only for the steps that use them. A default can read parameters.
It stays in its own file. Policy defaults and group scopes are still
in development.

The entry `args` holds arguments by name, as `args` of an invocation
does. It is the only way to give a default to an argument whose name is
a structural property, such as `title`:

```rcl
defaults for report: args.title: "Weekly"
```

An invocation that gives the argument, by its name or through `args`,
takes no default for it.

## Declare a read-only command

```rcl
exec.read "git rev-parse HEAD" as rev

output: rev.text
```

`exec.read` means `exec` with `readOnly: true`, even when the default is
`false`. A second `readOnly` on that invocation is an error. You can also
write `exec.read ["git", "rev-parse", "HEAD"] as rev`.

This is your assertion. The command can still change state. Runcil reports
`changed: false` and keeps the usual exit policy. Exit code 1 fails unless
you accept it with `okCodes`. The separate `probe` operation in the language
specification accepts every exit code and adds an `ok` field.

## Guard a step

Put `when` after the argument and any alias. A false guard skips the
step before it evaluates the arguments.

```rcl
param note: string? = null

exec.read ["echo", note] as log when note has value

output: log.text ?? "skipped"
```

With `--note ready`, the result is `"ready"`. With no argument it is
`"skipped"`. The guard also tells the checker that `note` is a string
when the command runs. The property `when: note has value` has the same
effect. Choose one form per step. The formatter keeps your choice.

## Skip work based on a path

```rcl
param marker: string

exec.read "echo ready" as check, creates: marker

output: check.text ?? "skipped"
```

`creates` skips the command if the path already exists. `removes` skips it
if the path is absent. Runcil checks `creates` first. A dangling symbolic
link counts as present. Relative paths start at the engine's working
directory, even when the command has its own `workdir`.

A skipped step has zero attempts and no process fields or output.
Check `check.succeeded` or use a fallback to read an optional field.

## Pass input to a program

Give `exec` a string or bytes as `stdin`. Runcil encodes a string as
UTF-8 and writes exactly those bytes. It closes the pipe after writing
so the program sees the end of its input.

```rcl
param text: string

exec "wc -c" as size, stdin: text, readOnly: true

output: trim(size.text)
```

With `--text café`, the result is `"5"`. No newline is added.
Use `stdin: base64.decode("AP8=")` to send two binary bytes.
Omitting `stdin` gives the child an empty input.

`stdin` and the `content` of `file` have the type `stream`. A stream is a
reference to bytes outside the scenario: a string, bytes, or a file that
`fs.stream` names. Only an operation reads it, so `runcil check` reports
`RCL2402` for a stream in a string, a list, a record, an operator, a
function or an output. A `values` entry and the branches of `if`, `??` and
`match` can hold one:

```rcl
param fresh: bool

fs.stream "./dist/app.tar.gz" as artifact

exec "tar -tzf -", stdin: artifact.output if fresh else "", readOnly: true
```

`runcil check` accepts this scenario. A program that reads a file through
`fs.stream` needs a runtime pack with streams, so `runcil run` and
`runcil build` stop with a message that the pack does not know
`core/fs.stream`.

## Read a step's output

A result exposes the fields of its output. Here `site.version` reads
`site.output.version`. The built-in result fields take precedence, so
`site.succeeded` tells you if the command succeeded. Use the full path
to read a custom field with the same name.

```rcl
exec ["echo", "v1"] as site:
    output:
        version: result.text
        succeeded: "custom"

output:
    version: site.version
    explicit: site.output.version
    ok: site.succeeded
    label: site.output.succeeded
```

The program prints
`{"version":"v1","explicit":"v1","ok":true,"label":"custom"}`.

## Allow a value to be null

A nullable parameter accepts a value or an explicit `null`. Omitting the
argument uses its default. In this example, `args` contains only the supplied
fields. A list can hold both strings and nulls.

```rcl
param label: string? = null

output:
    input: args
    labels: ["build", label, null]
    empty: label == null
```

With no arguments the program prints
`{"input":{},"labels":["build",null,null],"empty":true}`.
Passing `{"label":null}` through `--args-file` keeps `"label":null` in
`input`.

## Format a record declaration

`runcil fmt` preserves type parameters, defaults and embedded types.
The question mark on a field name makes the field optional. A question
mark on its type lets the value be null.

```rcl
type Endpoint[T]:
    host: string
    port: int = 443
    options?: T?

params:
    embed Endpoint[string]
```

Checking record declarations and embedded parameters is tracked in
[#19](https://github.com/rnclang/runcil/issues/19).

## Reuse a record with different types

A generic record names the part that varies. Here `Page[Server]`
requires a list of servers. Use `Page[string]` for a page of names.

```rcl
type Page[T]:
    items: list[T]
    next?: string?

type Server:
    host: string
    port: int = 80

param page: Page[Server]

output: page.items
```

With `{"page":{"items":[{"host":"web"}]}}` in an argument file, this
prints `[{"host":"web","port":80}]`. The compiler resolves each use to
a concrete record. You can nest uses and give several arguments, as in
`Pair[Page[int], Page[Server]]` for a declaration `type Pair[A, B]`.
Give one type for each parameter.

## Read a partial configuration

Use `partial[T]` for a patch that supplies any subset of a record's
fields. A missing key stays absent, even when the original field has
a default. An explicit `null` still needs a nullable type.

```rcl
type Settings:
    host: string
    port: int = 80
    note: string?

param patch: partial[Settings]

output: patch
```

With `{"patch":{"note":null}}` in an argument file, this prints
`{"note":null}`. With `{"patch":{}}`, it prints `{}`. A nested record
keeps its required fields and defaults. Use `partial` on that record
too if its fields should be optional.

## Assign a record by field name

Use a smaller input record when a destination has extra optional fields.
The field order can differ. This also works inside lists and maps.

```rcl
type Input:
    name: string
    port: int
type Service:
    port: int?
    name: string
    region?: string

param input: Input

output: Service = input
```

With `{"input":{"name":"api","port":80}}`, the program prints
`{"port":80,"name":"api"}`. Assignment leaves `region` absent. Every
input field must exist in the destination, and every required destination
field must be required in the input. This includes fields with defaults.

Assigning a record to `any` gives a map of its present fields. This rule
also applies to nested records. A place that requires a specific map
type needs a map value.

You can compare a record with a value of type `any`. For example,
`input == json.decode(raw)` compares the present fields of `input`
with the decoded object. An absent field differs from a field set to
`null`. For `ports == {}`, the map `ports` supplies the type of the
empty map. Braces with fields and a list in square brackets take the type
of the other operand too: `labels == {tier: "web"}` compares two maps, and
`ratios == [1, 2]` two lists of floats.

## Build a record of a type

Write the type before the fields. Braces give a record anywhere in an
expression, and fields that the type gives a default can stay out:

```rcl
type Server:
    host: string
    port: int = 80

values:
    web: Server:
        host: "web01"
        port: 8080
    db: Server {host: "db01"}

output: [web, db, Server {host: "cache01"}]
```

This prints
`[{"host":"web01","port":8080},{"host":"db01","port":80},{"host":"cache01","port":80}]`.
A type and a colon at the end of the line start a block, as in
`web: Server:`. Such a block stands after a key. `list[Server]:` takes
elements and `map[int]:` takes entries. In braces over several lines, a
line break ends a field. Where a block can stand, `runcil fmt` writes such
braces as the block, with a type before them and without one.

Braces and a block of fields mean the same. The place decides what they
are: a map where a map is expected, as after `env:` of `exec`, and a record
otherwise. A type before the braces decides it in every place:

```rcl
param stage: string
param labels: map[string] = {}

values:
    ports: map[int] {http: 80, https: 443}
    settings: {mode: "test"}

exec "make", env: {MODE: "test", "JOBS_$stage": "4"}
```

`ports` is a map and `settings` a record. A quoted key of a map can insert
values. `{}` is the empty map or the record without fields. It takes its
type from its place, as in `labels == {}` and `merge(labels, {})`. Where
nothing gives a type, write it: `map[string] {}`.

The properties `policy`, `args`, `using` and `outputs` hold fields, in a
block or between braces. The braces also stand on the line of a step:

```rcl
exec "make test" as tests, policy: {attempts: 3, delay: 5s}, outputs: {tries: result.attempts}

output: tests.output.tries
```

After a dash, a name and a colon are always a key: `- Server: "foo"` is a
record with the field `Server`. In the same way `web: Server` reads the
value `Server`, whatever types the file declares. If a type has that name,
`runcil lint` points at it with the rule `misleading-type-reference`. Quote
the key, as in `- "Server": "foo"`, to say that it is a field.

## Copy fields into a record

Use `forward` to copy matching fields from a record. Give the receiver
a field explicitly to override the source, before or after `forward`.

```rcl
type Input:
    host: string
    port?: int
    region: string
type Server:
    host: string
    port: int = 80

param source: Input

values:
    web: Server:
        forward source only [host, port]
    admin: Server:
        forward source except [region]
        port: 443

output: [web, admin]
```

With `{"source":{"host":"edge","region":"eu"}}` in the argument file,
the two ports are 80 and 443. A missing field uses the receiving
default. An explicit `null` keeps its value if the field is nullable.
The source can be a nested record such as `config.server`.

Between the braces of a typed record, `forward` is one more entry:
`Server {forward source except [region], port: 443}`. A module invocation
takes it in its block or on its line:
`deploy "web01", forward params only [release], host: server`.

## Build a record from local values

A bare field reads the value with the same name. Mix it with explicit
fields to rename a value or compute a new one.

```rcl
param name = "web"
param servicePort = 443

output: {name, port: servicePort, tls: servicePort == 443}
```

This returns `{"name":"web","port":443,"tls":true}`. Use `output: name`
for just the string or `output: {name}` for a record with one field.
In an indented block, `runcil fmt` expands a lone shorthand field to
`name: name` on its own line. A map still needs explicit key and value
pairs in a block.

## Project and filter a list

A list comprehension can stand inside a call, another expression or a
parameter default. Use `when` to skip an item before the projection runs.

```rcl
param ports = ["443", "bad", "80"]

output: [parse[int](s) for s in ports when s != "bad"]
```

The result is `[443,80]`. The filter keeps `"bad"` out of `parse`.
Without `when`, every item contributes one value. A list keeps its input
order. A map supplies its values in key order. Use a `collect` block for
a key, an index or a block of fields.

## Transform a collection

`collect` makes a list from another list or map. Use `when` to filter elements
and `key` to make a map instead.

```rcl
param hosts: list[string]
values:
    endpoints: collect
        each: host in hosts
        when: host != ""
        item: "https://$host"
output: endpoints
```

With two names in `each`, the first is a list index or map key. Lists keep
their order and maps visit keys in ascending order. A repeated output map key
reports `RCL4007` at `key`.

Use a block of fields under `item` to build a record per element.

```rcl
param hosts: list[string]

output: collect
    each: i, host in hosts
    item:
        index: i
        endpoint: "https://$host"
```

With `--hosts web --hosts db`, the first record is
`{"index":0,"endpoint":"https://web"}`. The [collection example](fuzz/seeds/collect-item.rcl)
uses record fields to construct a map.

## List servers

Start each list element with `-`. In a record, align the remaining keys
with the first one. Each record in the list can give the same fields in
a different order.

```rcl
values:
    servers:
        - name: "web01"
          port: 80
        - port: 443
          name: "web02"

output: collect
    each: server in servers
    item: "$(server.name):$(server.port)"
```

This prints `["web01:80","web02:443"]`. The [server example](fuzz/seeds/servers.rcl)
also uses nested records and a list of strings.

To sort the servers by port, use `each: server in servers |> sortBy("port")`.
Servers with the same port keep their original order. Choose a required
field of type `int`, `float`, `string`, `duration` or `datetime`. A constant
field name is checked at compile time. If the name comes from a parameter,
an invalid choice reports `RCL4005` even when the list is empty.

## Combine records with different optional fields

A list or a choice can use records with different types. If either type
accepts both values, Runcil uses that type. If both do, the first wins.
Otherwise the field names must match. Runcil takes the fields in the
first record's order and finds a common type for each field. A field
that can be absent on either side stays optional.

```rcl
type Local:
    host: string
    port?: int
type Remote:
    port: int
    host?: string

param localServer: Local
param remoteServer: Remote

output: [localServer, remoteServer]
```

With `{"localServer":{"host":"web"},"remoteServer":{"port":80}}`,
the result is `[{"host":"web"},{"port":80}]`. The same rules apply to
`if`, `match`, `??` and inferred type arguments.

## Return structured data

A block of fields in `values` or `output` builds a record. Use a dot to read
a field. Each field can have its own type.

```rcl
param env: string

values:
    server: name: "web-$env", port: 8080

output:
    endpoint: "$(server.name):$(server.port)"
    secure: false
```

With `--env prod`, this prints `{"endpoint":"web-prod:8080","secure":false}`.
For a map, give the output a type, or write the type and a colon before
an indented block of entries. Keys are string expressions. Quote literal
keys and leave variable names unquoted.

```rcl
param service: string
output: map[int] =
    service: 8080
    "metrics": 9090
```

To reuse the map, give it a name. Here `--service web` sets the key
`web`. Passing `--service metrics` produces `RCL4007` at the second key.

```rcl
param service: string
values:
    ports: map[int]:
        service: 8080
        "metrics": 9090
output: ports
```

## Write nested fields with dots

A dotted key creates nested fields. Keep entries that share a prefix
next to each other. A quoted key such as `"app.port"` stays a single key.
In a map each part of a dotted key reads a variable. If an argument
or field name occurs twice, `runcil fmt` keeps the entries separate
so that `runcil check` can report the duplicate.

```rcl
param group: string
param role: string

values:
    config:
        app.host: "api"
        app.port: 443
    groups: map[map[string]]:
        group.role: config.app.host

output: groups
```

With `--group frontend --role owner` the program prints
`{"frontend":{"owner":"api"}}`. To use the value of a field as one
map key, put the expression in parentheses, as in `(config.app.host): 443`.

## Give properties before a step

A line `@[key]: value` before a step gives one of its properties, so the
step can keep its one-line form. The prefix properties come first, in
their order, and `runcil check` treats them as the step's own properties:
the same checks, the same plan and the same order of evaluation as the
block form.

```rcl
param name: string = "world"

@[env.NAME]: name
@[output]: string = result.text
exec.read ["sh", "-c", 'echo "Hello, $NAME"'] as greeting

output: greeting.output
```

With `--name Ada` the program prints `"Hello, Ada"`. Directives such as
`@build(os): "linux"` and `@nolint(rule): "reason"` stand before the
prefix properties.

`@nolint` keeps the named lint rules from reporting advice about its owner,
and its reason says why. A selector in square brackets limits it to the
advice about one property, by the path of the property in the canonical
text, whatever its layout:

```rcl
@nolint(missing-title): "The command says what the step does"
exec "make install"

@nolint(attempts-without-delay)[policy.attempts]: "The service restarts at once"
exec "curl https://example.com/health", policy.attempts: 3
```

The directive can also stand before a record type, a session, `output` or one
element of a list block. Before an element it silences the advice inside that
element, and the other elements keep theirs:

```rcl
type Server:
    host: string

values:
    items:
        @nolint(misleading-type-reference): "The key comes from the report format"
        - Server: "foo"

output: items
```

`check` reports a rule that is not registered (`RCL2010`), a selector that
names a property the owner does not give, and an empty or computed
reason. `runcil lint` reports an entry that matches no advice of its rule
as `unused-nolint`. A comment never keeps a rule quiet.

## Select the source for a target

A program is built for one target: an operating system, `linux` or
`darwin`, and an architecture, `amd64` or `arm64`. `@build` keeps the
import, declaration, binding or step after it only for the targets of its
condition, and `@unit.build` does the same for the whole file.

```rcl
@unit.build(os): ["linux", "darwin"]

@build(os): "linux"
exec.read ["uname", "-s"] as system

@build(os): "darwin"
exec.read ["sw_vers", "-productName"] as system

@build: build.arch == "arm64" and build.os != "darwin"
message "Linux on ARM"

output: system.stdout
```

A condition is static: it reads `build.os` and `build.arch`, string
literals, `true` and `false`, and the operators `==`, `!=`, `in`,
`not in`, `not`, `and` and `or`. `@build(os): ["linux", "darwin"]` is
short for `@build: build.os in ["linux", "darwin"]`.

Selection happens before the check. A removed owner is absent: an import
that the target removes is not read, a name that only a removed owner
declares is unknown, and a removed step has no result, no event and no
part in the program. `run` builds for this machine. `build`, `check`,
`test` and `doc` take `--target os/arch` for another target, and the check
uses the profile of that target. A directory leaves out the files that the
target excludes, and a file that the command names is the error `RCL2108`.
`fmt` needs no target and formats every branch.

The profile of the target is that of the program. A step that works on a
machine is checked with the profile of that machine, and the machine of an
entry file is the one that runs the program. `check`, `test` and `doc` take
`--os linux` or `--os darwin` to check the steps of each entry file as on a
host with that system, as a run over an inventory does. `--os` selects no
source; `--target` still does. An operation that the profile lacks is the
error `RCL2104` at its name.

## Name the machine of a step

A `sessions` block declares the machines that a scenario works on. A step
names its session before its head; a step without one works on the machine
that runs the program. The settings of a session stand on its line, or in a
block after a colon.

```rcl
sessions:
    web: ssh:
        host: "web01"
        user: "deploy"
        agent: true
    root: sudo via: web

exec "uptime"
web.exec "uptime"
root.file "/etc/motd", content: "managed\n"
```

Each session has the profile of its machine: an `ssh` session has `linux`
unless its constant setting `os` names another profile, `sudo` has the
profile of the session of `via`, and `local` that of the program. So
`root.file` is checked with `linux` even in a program for macOS. The check
reports a setting that the type does not have, a missing setting, a
session that a setting names before it is declared, and a session where a
value is needed.

A session is opened when the first operation needs it, and closed when its
scope ends. The program then compares the kernel of an `ssh` machine with
that of its profile and stops the operation with `RCL5307` if they differ,
so no step runs on a machine of another system.

`local` and `sudo` stand for a session without a declaration, as in
`sudo.exec "id"`. A group can have sessions of its own, and `on` names the
machine of all its steps:

```rcl
group "Restart the web server":
    sessions:
        root: sudo

    on: root

    steps:
        exec "nginx -t"
        exec "systemctl restart nginx"
```

A module works on the machine that its caller gives it: `web.deploy "1.4"`
runs the module `deploy` on `web`. A module that needs a second machine
declares it with `session backup: host`, and the caller binds it:

```rcl
import "./archive.rcl"

sessions:
    storage: ssh:
        host: "backup01"
        user: "backup"
        agent: true

archive "/var/lib/app":
    using:
        backup: storage
```

A module is checked with the profile of each machine that its invocations
give it. An operation that one of these profiles lacks is `RCL2104` in the
file of the module, so a module that uses `package` passes until something
invokes it on a Mac.

`build` and `run` refuse an entry scenario with such a declaration with the
status 2, because only a caller binds the session.

## Run over an inventory

An inventory file lists hosts (inventory.md of the specification). A
scenario that loops over hosts itself declares a parameter of the type
`Inventory`; `Host` and `Inventory` need no import. Its program reads the
file from `--inventory` and selects hosts with `--limit`:

```rcl
param inventory: Inventory

message "$(len(inventory.hosts)) hosts"
```

The parameter has no option of its own, and the entry scenario can have
only one (`RCL2211`).

A scenario without such a parameter runs on every selected host, over `ssh`:

```yaml
# hosts.yaml
defaults:
  user: deploy
groups:
  web: {vars: {domain: example.com}}
hosts:
  web01: {address: 10.0.0.11, groups: [web]}
  web02: {address: 10.0.0.12, groups: [web]}
  db01: {address: 10.0.0.21, vars: {domain: db.example.com}}
```

```text
$ runcil run --inventory hosts.yaml --limit web --become site.rcl
```

The run first opens a session to every selected host, logs in, tests `sudo`
and binds the parameters of the scenario. If a host fails this check, no
host changes. Then the scenario runs on the hosts, five at a time. After the
first failure no further host starts, and those that run go on to their end.

A parameter gets the value of its option, else the value of `vars` with its
name, else its default. A parameter of the type `Host` gets the host itself.
With `--verbose`, the run says for each host where the values come from.

At its end, the run lists the selected hosts and names those that are left:

```text
Hosts:
  changed      web01
  not reached  web02 (RCL5301)
Run again on the rest: --limit=web02
```

These options stand before the path of the scenario:

| Option | Meaning |
|---|---|
| `--forks n` | How many hosts are checked, and run, at the same time. The default is 5 |
| `--max-failures n` | After how many failed hosts no further host starts. The default is 1. A host that fails the check counts |
| `--user name` | The user to log in as, before the one of the file |
| `--identity-file path` | A file with a private key for the login. The agent is always tried |
| `--ask-password` | Ask for the password of the login |
| `--verify known\|new` | Whether the key of a host must be in `~/.ssh/known_hosts`, the default, or a new host is added |
| `--os linux\|darwin` | The system of the hosts. The default is `linux` |
| `--become` | Work through `sudo` |
| `--become-user name` | The user of `sudo`. The default is `root` |
| `--ask-become-password` | Ask for the password of `sudo` |

## Preview a run

A dry run goes through a scenario and changes nothing. It makes the reads,
compares each file with its new content, and leaves out the other changes
(dry-run.md of the specification). Take this `app.rcl`:

```rcl
file "/opt/app/app.conf":
    content: "port 8080\n"

exec ["systemctl", "restart", "app"]
```

```text
$ runcil run app.rcl --dry-run
Success: 0 ok, 0 changed, 0 skipped, 0 failed, 2 planned, 0 unknown in 0.0s
planned app.rcl:1:1 file on local (changed: true)
  --- /dev/null
  +++ /opt/app/app.conf
  @@ -0,0 +1 @@
  +port 8080
planned app.rcl:4:1 exec (changed: null)
Dry run: 2 operations planned, 0 steps unknown
```

With `--exit-code`, a dry run that leaves a step planned or unknown ends with
the status 4, and with 0 if nothing is left to do. A file with
`sensitive: true` is reported without its diff.

A value that only a run can give, such as the output of the process above, is
unknown in a dry run. An expression that reads it is unknown too. A step with
an unknown guard is reported as unknown, because it may run or not.

## Run the steps of some tags

`@tags` marks a step, a group or a `match` step, and `@unit.tags` marks every
step of a file:

```rcl
param release: string

@tags(always)
exec.read "uname -r" as kernel

@tags(install, upgrade)
exec ["app", "install", release]

@tags(never, rollback)
exec "app rollback"

message "The kernel is $(kernel.text)"
```

```text
$ runcil run app.rcl --list-tags
always
install
never
rollback
upgrade
$ runcil run app.rcl --release 1.4 --tags install
$ runcil run app.rcl --release 1.4 --tags rollback
$ runcil run app.rcl --release 1.4 --skip-tags install
```

`--tags install` runs the first two steps: `always` is selected with every
tag. A list with `never` runs only if `--tags` names a tag of that list, so
the rollback needs `--tags rollback`. `--skip-tags` wins over `--tags`.

A step that a run performs cannot read a step that the run leaves out. The
program says so before its first step, with the positions of both steps and
the status 2. `runcil check` finds such a read for a run without options
(`RCL2012`).

## Show earlier runs

A run writes a record: who ran which program, with which arguments, what it
changed and how it ended (tool.md of the specification, section "The record
of a run"). `runcil history` lists the records of a directory, the oldest
first:

```text
$ runcil history --history records
ID       STARTED                      USER    MACHINE  ENTRY    STATUS   CHANGED
run-mon  2026-12-21T08:00:00.100000Z  deploy  build01  app.rcl  success  0
run-tue  2026-12-22T08:00:00.100000Z  deploy  build01  app.rcl  running  1
```

`runcil history --history records --last` shows the newest record with its
steps, and `runcil history --history records run-mon` shows the record of
that run. A positional argument is always an id. Without `--history`, the
command reads the directory where a run writes its record by default, or the
one that `RUNCIL_HISTORY` names.

A run without an end in its record has the status `running`: it still goes
on, or its program was killed. `runcil run app.rcl --history=records` writes
the record into another directory, and `--no-history` or `RUNCIL_HISTORY=off`
writes none. The record names every file of the project that the program was
built from, with its SHA-256.

## Give a step a title

`title` says what a step does, and the progress on standard error shows
it. An operation has at most one title: in its block, on the line of its
head or before it.

```rcl
param app: string = "web"

@[title]: "Building $app"
exec ["echo", "build", app]

exec ["echo", "install", app], title: "Installing $app"
```

A group needs exactly one title: `group "Deploying $app":`, `@[title]`
before `group:`, or `title` in its block. `runcil` parses and formats
groups but does not check them yet.

`title` and the other structural properties are never names of arguments
in the block. An argument with such a name goes in `args`, as in
`args.title: "Annual report"`. `description` is an ordinary argument
name.

## Convert an argument

Save the following as `count.rcl` and run `runcil run count.rcl --text 3`.
It prints `6`.

```rcl
param text: string
output: parse[int](text) * 2
```

`parse` takes one string. You can also write `parse[int](text: text)`.
Use `parse` to read text as `int`, `float`, `bool`, `string`, `duration` or
`datetime`. A failed conversion reports `RCL4006`. Integer overflow in
arithmetic reports `RCL4001`.

Use `convert` for a typed value. For example, `convert[int](42.0)` gives
`42`. The checker rejects `convert[int]("42")` because that input needs
`parse`. A fractional value such as `42.5` fails with `RCL4006` because
the conversion would lose information. Converting a list or map applies
the same rules to each element or value.

## Decode a document

[Read the first release name](examples/releases/README.md) from an
argument file or a command. The examples show how to require a string,
keep a missing key out of a report or return JSON null for an empty list.

Use `json.decode(raw)` or `yaml.decode(raw)` for a value of type `any`.
For example, `output: json.decode(raw).releases[0].name ?? null` returns
the first name if available. The explicit form `json.decode[any](raw)`
means the same thing. Assigning the result to a typed output never
changes how the decoder reads the document.

Use `json.decode[T]` or `yaml.decode[T]` to read a document as a specific
type. Save this example as `release.rcl` and run `runcil run release.rcl`.
It prints `{"name":"web","port":8080}`.

```rcl
type Release:
    name: string
    port: int = 8080

param data: string = '{"releases":[{"name":"web"}]}'

output: data |> json.decode[Release](at: "/releases/0")
```

Omit `at` to read the whole document. The optional JSON Pointer selects a
value before type checking. Escape `/` as `~1` and `~` as `~0` in a key.
A malformed pointer gives `RCL4005`, a missing path gives `RCL6104`, and
a value that does not fit the requested type gives `RCL6103`.

If the data is already a map, a record or a value of type `any`, use
`bind[Release](data)` to check it against the declaration. An absent
field can take its default. An explicit `null` must fit the field type.
Unknown fields and incompatible values give `RCL6103` with the path to
the offending value.

A lookup on `any` can be missing. The entire output needs a value
(`RCL2303`). Use [a fallback](examples/releases/lookup.rcl) to return
JSON null or [an inferred record](examples/releases/report.rcl) to omit
the missing field.

## Check a value before using it

Use `is T` to test a value without converting it. For example, an
inventory can contain an integer port, a string or no port at all.

```rcl
param server: any

output: server.port if server.port is int else 8080
```

With `{"server":{"port":443}}` in an argument file, this prints `443`.
With `{"server":{"port":"443"}}` or `{"server":{}}`, it prints `8080`.
The guard applies to the same name, field or constant index in the
branch where it holds.

`servers is list[Release]` checks every entry. Each record must have
all required fields, including those with defaults, and no extra keys.
Use `bind[Release]` to supply defaults. A missing value fails every
type test, including `is any`. An explicit null matches `any` and
nullable types such as `int?`.

## Render a text template

Save the following as `greeting.rcl`. Use `runcil fmt greeting.rcl` to
format it or `runcil fmt --check greeting.rcl` to check the formatting.

```rcl
template greeting:
    param name: string
    text: "Hello, $name!"

test "Basic greeting":
    template: greeting
    input:
        name: "Ada"
    expect: "Hello, Ada!"

output: render(greeting, name: "Ada")
```

Run `runcil check greeting.rcl` to check the scenario and the test.
`runcil run greeting.rcl` prints `"Hello, Ada!"`. A template has its own
parameters and values. It cannot read a parameter of the scenario unless
you pass the value in the call.

Run `runcil test greeting.rcl` to execute the test. The command builds a
separate native program for the selected tests and caches it. It runs no
scenario steps and needs no scenario arguments. Without a path,
`runcil test` looks for `.rcl` files below the current directory. Files
selected through several paths or links contribute tests once. The first
path identifies failures. Imports are always checked and their tests run
only when you select those files too.

Change the expectation to `"Hi, Ada!"` and run the test again. The command
prints the following line on standard error and exits with status 1.

```text
greeting.rcl:5:1: test "Basic greeting" failed
```

An evaluation error also fails the test and reports a diagnostic. In both
cases the command continues with the remaining tests. All selected files
must pass the check before any test runs.

## Write a multiline string

A block starts four spaces beyond its key. Use `|` to preserve line breaks
or `>` to join ordinary lines into paragraphs. Prefix the marker with `f`
to insert values. Without that prefix, even `$name` stays literal.

```rcl
template welcome:
    param name: string

    text: f>-
        Hello,
        $name!

        Ready.

test "Greeting on two lines":
    template: welcome
    input:
        name: "Ada"
    expect: |-
        Hello, Ada!
        Ready.

output: render(welcome, "Ada")
```

Save this as `welcome.rcl` and run `runcil test welcome.rcl`.
The blank line in the folded block separates two paragraphs. The expected
text uses a literal line break. The `-` on both markers drops the final line
feed. Omit it to keep one final line feed or use `+` to keep trailing
empty lines too.

To insert a list of strings as separate lines, put `$[names]` alone on
a line in an `f|` or `f>` block. Spaces before the dollar sign indent
each nonempty inserted line. An empty list removes the insertion line.

```rcl
template hosts:
    param names: list[string]
    text: f|
        hosts:
          $[names]

output: render(hosts, ["web01", "web02"])
```

This prints `"hosts:\n  web01\n  web02\n"`. The same insertion
works in a `.rclt` template file.

A section builds such a list inside the template. `each` repeats its text,
`when` keeps an element or drops it, and `separator` joins the texts where
`$[...]` names the section directly. Other insertions, such as
`$[sort(hosts)]`, join with a line feed.

```rcl
template ssh:
    param names: list[string]
    param proxy: string? = null

    section hosts:
        each: name in names
        separator: "\n\n"
        text: f|-
            Host $name
                User deploy

    section jump:
        when: proxy has value
        text: "ProxyJump $proxy"

    text: f|
        $[hosts]
        $[jump]

output: render(ssh, ["web01", "web02"])
```

This prints `"Host web01\n    User deploy\n\nHost web02\n    User deploy\n"`.

A template with `data` instead of `text` gives typed data. Name the type
after `returns`, or leave it out to use the type of the data.

```rcl
template pair:
    param port: int
    data:
        port: port
        tls: port == 443

output: render(pair, 443).tls
```

This prints `true`.

## Import a template

Put the `template greeting` declaration above in `lib.rcl` and save
the following as `main.rcl` beside it. Run `runcil run main.rcl`.

```rcl
import "./lib.rcl"

output: render(lib.greeting, "Ada")
```

A path starts at the file containing the import. The project root is
the nearest ancestor with a `runcil.yaml`, starting at the entry's
directory. Without a manifest the entry's directory is the root.
A path must stay inside the project, even through symbolic links.
The checker reads every reachable module and checks its tests without
running its scenario.

Use `--project-root DIR`, `--max-file-size 256MiB` or
`--max-project-size 1GiB` with `check`, `build` or before the path in
`run` to override the root or the default limits. Sizes are positive
integers with an optional unit of B, KiB, MiB, GiB or TiB.

`runcil.yaml` holds the settings of the project. Only `language` is
required:

```yaml
language: 1

secrets:
  registryToken:
    env: REGISTRY_TOKEN

limits:
  maxFileSize: 64MiB
  maxProjectSize: 512MiB

lint:
  camel-case: error
```

An option of the command line wins over a limit of the manifest.
[docs/run.md](docs/run.md#secrets) describes the sources of secrets. Every
command that loads a project checks the whole manifest first. It prints each
error with its place, such as `runcil.yaml:3:1`, checks nothing and exits
with 2. The sections `packages` and `allow` are checked and have no effect
yet.

## Name what the prelude gives

Operations such as `fs.read` and record types such as `Host` need no
import. A name that the file declares comes before them:

```rcl
import "std/prelude" as p
import "./fs.rcl"

type Host:
    rack: int

param inventory: Inventory
param spare: p.Host

fs "/srv"
p.fs.read "/etc/hosts"
sudo.p.exec ["true"]
```

`fs` invokes the module, and `Host` is the type with the field `rack`. The
import of `std/prelude` gives the names that the file hides: `p.Host`, and
`p.fs.read` for the operation. `p.Error` and `p.FileInfo` are types that
have no plain name. Every file resolves names by its own declarations, so
the hosts of `inventory` are still those of the prelude. A parameter, a
value and a session can be named `sudo` or `ssh`, but not `local` or
`target`.

The rule `hides-prelude-name` of `runcil lint` points at a declaration that
hides such a name.

## Generate a scenario reference

Use whole lines that start with `##` to describe a file or declaration.
Leave a blank line after the file description unless it ends the file.
For a parameter or template, put the comment immediately above it at
the same indentation.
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
A reference lists the parameters, output type, direct imports and public
template signatures. A template used through two aliases appears once.
See the [example with an imported template](docs/design/doc/project/reference.md)
and its [version 1 JSON](docs/design/doc/project/reference.json).

Choose `--format html` for a single offline page. The contents link to
files and template signatures. The first link lets keyboard users skip
the contents and go straight to the reference. The page uses local fonts
and needs no scripts or network connections.

Review your comments before sharing a page. Defaults appear as hidden.
`--show-defaults` publishes single-line scalar literals on scenario
parameters. Computed defaults, template defaults and resource contents
stay private.

With no paths, `doc` selects the current directory. Directories select
regular `.rcl` files recursively. Use `--project-root DIR` if entries in
different directories need one common root. The size options of `check`
apply. An existing output path is an error. Use `-o -` for standard
output. Input and output errors exit with 2. Source errors exit with 3.
Name a repeated record if describing its fields would expand one output
type beyond 1 MiB or 128 levels. The command stops before publishing it.

## Render a template file

Use `source` to keep a template body in a separate `.rclt` file.
The file uses the same `$name`, `$(expression)` and whole-line
`$[fragments]` insertions as a formatted block. Its own final line
break is preserved.

```rcl
template notice:
    param name: string
    source: "./notice.rclt"

test "Notice":
    template: notice
    input:
        name: "Ada"
    expect: "Hello Ada!\n"

output: render(notice, "Ada")
```

Save `Hello $name!` followed by a line break in `notice.rclt`.
Save the scenario as `main.rcl`, then run `runcil test main.rcl`
or `runcil run main.rcl`. The external file is checked
with the scenario, and errors cite the file and line. Built programs
carry its rendered code, so the file is no longer needed to run them.

## Embed static files

Use `resources` to ship a file inside a built program. For example, write
`printf 'web\r\n' >name.txt` and save this scenario as `page.rcl`.

```rcl
resources:
    label: text "./name.txt"
    raw: bytes "./name.txt"

template page:
    text: "$(trim(resources.label)) $(len(resources.raw))"

test "server label":
    template: page
    expect: "web 5"

output: render(page)
```

`runcil test page.rcl` verifies the label. `runcil run page.rcl` prints
`"web 5"`. The text retains CRLF until `trim` removes it. `len` counts
bytes for binary data and Unicode code points for strings.

Paths are relative to the declaring file. Each module sees its own
resources. The plan records paths, sizes and SHA-256 digests. The built
program includes the contents it uses and can run without the files.
Keep secrets out of static files.

## Format a match step

`runcil fmt` puts a single invocation next to its patterns if the whole
line fits in 100 columns. A comment or a second step keeps the body
indented. The `else` branch always keeps its block.

```rcl
match family:
    "debian", "ubuntu": message "apt"
    "fedora": message "dnf"
    else:
        message "unknown"
```

A `match` value has no colon after its subject. Each arm supplies one
value, which can itself be a block or a nested `match`.

```rcl
param system: string

output: match system
    "debian", "ubuntu": ["apt", "install"]
    "fedora": ["dnf", "install"]
    else: ["unsupported"]
```

Run this example with `runcil run main.rcl --system ubuntu` to print
`["apt","install"]`. The program evaluates the subject once and runs only
the selected arm. Without `else`, an unmatched value reports RCL4010 at
the subject. All arms must return the same type.

A match **step** can be parsed and formatted. Checking and running steps
of this form are still in development.

## Inspect constant folding

`runcil build --emit=plan` shows the checked expressions used by the
native backend. For this scenario the binding holds the integer `3`.
The expression that reads `port` runs when the program starts.

```rcl
param port = 8000

values:
    offset: 1 + 2
output: port + offset
```

To compare both evaluation paths in a test, build the same source twice.

```sh
runcil build --emit=plan -o folded.json main.rcl
RUNCIL_FOLD=off runcil build --emit=plan -o computed.json main.rcl
```

The second plan retains the addition. Both builds check constants for
errors, including in arguments and guards. An unused branch within a
constant expression stays lazy. Calls that need a record layout still
run in the generated program.

## Check language conformance

Build a host kit and a runtime pack as described in [Packs and kits](AGENTS.md#packs-and-kits).
With a runtime checkout next to this repository, run the following from the
root of this repository.

```sh
export RUNCIL_TOOLCHAIN="$PWD/target/kits:$PWD/../runtime/target/packs"
cargo test -p rcl-conformance -- --nocapture
```

The harness reads the files pinned by `spec.lock`. It checks parsing,
canonical formatting and diagnostics. The tool stage builds `runcil` and
calls `runcil run --link objects` on each scenario with `output: args` to
compare supplied arguments or the exit status. It needs a pack and kit
for the host. To work on the parser without those tools, add
`--skip tool_cases_of_the_specification --skip test_projects_of_the_specification --skip evaluate_cases_of_the_specification --skip run_cases_of_the_specification --skip run_cases_of_the_examples --skip an_expression_that_reads_an_unknown_value_is_unknown --skip sources:: --skip streams:: --skip no_output_of_a_program_shows_a_secret`
after the `--` separator.

The `evaluate` stage builds one program for each case file and starts it
once for each case, with the number of the case and its arguments on stdin.
It compares the value on stdout or the error of the `end` event. A case
that refuses to build fails alone. `RUN` names the targets whose programs
this machine starts, such as `RUN="darwin/arm64 darwin/amd64"`. Without it,
that is the host. A case for another target is counted and not run. With
`RUNCIL_FOLD=off` the checker leaves every constant expression to the
program, and the results must stay the same.

The programs of the harness are linked as `objects`, which is fast.
`RUNCIL_LINK=merged` links them as `runcil build` does by default. A case has
to end the same in both modes, and a failure names the mode of its program.
Every run of the suite links one more program as `merged`, with a sample of 40
run cases from all files. All cases of `evaluate` and `run` have programs of
this mode every night and for the tag of a release.

Every night, 1,000 random expressions run in one program. The kind of each
value must be the type that the checker gave the expression. `RCL_SEED`
selects the expressions, and a failed run prints it.

```sh
RCL_SEED=1 cargo test -p rcl-conformance --test stages random_expressions -- --ignored --nocapture
```

The `run` stage also builds one program for each case file and starts it once
for each case. The machine of a case is not real: the harness answers each
call of an operation, each wait and each question for a secret with the text
of the case, over the pipes that `RUNCIL_WORLD` names. It compares the calls,
the events, the output, the error and the exit status, and prints the time of
the stage. The programs need the test pack of the runtime, which speaks this
protocol. Build it next to the normal one with
`cargo xtask pack --variant test`.

The `test` stage runs `runcil test` in a fresh directory for each project.
It checks the exit status, empty stdout, all reported failures and the
first diagnostic for an invalid project.
The `doc` stage checks the complete JSON object in two checkout directories
and reverses the order of successful selections. It checks that generation
leaves the inputs unchanged and needs no toolchain.
A missing command counts as a failure even when a case expects status 2.

[Known failures](conformance/expected-failures.txt) identify individual
cases by file and name. A case of the `run` stage also names the issue that
makes it pass. New failures, unexpected passes and removed cases
fail the suite. Remove a line when its case passes. No case of
`slice1.yaml` can be listed.

The grammar corpus of the specification, `conformance/grammar/corpus.json`,
holds short inputs derived from the grammar with the results of the
reference review. `cargo test -p rcl-conformance --test grammar_corpus`
parses each input with `rcl-syntax` and compares acceptance, the code and
position of the first error, and the tree: no node may cross a node of the
reference reading. The constraints of section 33.15, `RCL1201` to `RCL1205`,
come after the grammar and are left out, except `RCL1205` where the corpus
gives it to a statement that starts with a reserved word (section 3.3). An
accepted file must also format to a text that formats
to itself and parses to the same tree, layout and spans aside. A disagreement
names the pin, the input, the expected and the actual result. The pinned commit decides the corpus; a pin
without the file has nothing to compare. [Known failures of the corpus](conformance/grammar-corpus-failures.txt)
name each input by its root and its source as a JSON string, with the same
rules as the other list.

## Design notes

The [design for `runcil doc`](docs/design/doc/README.md) compares Markdown,
JSON and offline HTML for two working scenarios.

## Project

`runcil` is written in Rust. It replaces
[godexer](https://github.com/go-extras/godexer), which stays as the working
implementation in Go. `runcil` is not compatible with godexer: it reads
neither GDX scenarios nor the YAML form of godexer, and it has no converter
for them.

Runcil has three repositories:

- [rnclang/rnclang](https://github.com/rnclang/rnclang): the specification of the language.
- [rnclang/runcil](https://github.com/rnclang/runcil): the `runcil` command.
- [rnclang/runtime](https://github.com/rnclang/runtime): the runtime that every built program
  contains.
