# Read the first release name

Run these examples from `examples/releases`. Each uses the same input
as [releases.json](releases.json).

```json
{"releases":[{"name":"api","port":8080}]}
```

The commands below show the JSON written to standard output. Runcil
writes progress and errors to standard error.

## An argument file

The keys at the top level supply the scenario parameters. Runcil reads
the file for you. [arguments.rcl](arguments.rcl) makes the name optional.

```rcl
param releases: any

output: releases[0].name ?? null
```

```sh
runcil run arguments.rcl --args-file releases.json
# "api"
```

Use [validated.rcl](validated.rcl) to check **every** release before
the first step. It declares `param releases: list[Release]`. A bad second
entry fails even if the script only reads the first. An empty list passes
this check, then `releases[0]` fails with `RCL4004`. Use the dynamic
lookup above if an empty list should give `null`.

## A command that prints JSON

For text in a string called `raw`, one call requires a string at the
selected path.

```rcl
output: json.decode[string](raw, at: "/releases/0/name")
```

In [command.rcl](command.rcl), `printf` stands in for a tool that prints
JSON. The fixed format `%s` preserves backslashes and percent signs in
`raw`. The alias `response` gives access to the command's standard output.

```rcl
param raw: string = '{"releases":[{"name":"api","port":8080}]}'

exec ["printf", "%s", raw] as response, readOnly: true

output: json.decode[string](response.text, at: "/releases/0/name")
```

```sh
runcil run command.rcl
# "api"
runcil run command.rcl --raw '{"releases":[{"name":"web"},{}]}'
# "web"
```

The decoder reads the whole document for syntax and duplicate keys,
then checks the selected name. A missing path gives `RCL6104`. A number
or JSON null at that path gives `RCL6103`.

## An optional name

[lookup.rcl](lookup.rcl) accepts any value at the leaf. The short form
`json.decode(raw)` means `json.decode[any](raw)`. Both spellings work
with a pointer and in a pipeline. The fallback
covers a missing name, an empty list or a null value. Without a fallback,
this top-level output can be missing and `runcil check` reports `RCL2303`.

```rcl
param raw: string = '{"releases":[{"name":"api","port":8080}]}'

output: json.decode(raw).releases[0].name ?? null
```

```sh
runcil run lookup.rcl --raw '{"releases":[]}'
# null
runcil run lookup.rcl --raw '{"releases":[{"name":42}]}'
# 42
```

A fallback cannot catch a decoder error or turn a number into a list.

## Several fields from one document

[report.rcl](report.rcl) decodes the text once in `values`. You choose
the output keys `name` and `port`. In an inferred record, a missing field
drops out of the result. A present null stays.

```rcl
param raw: string = '{"releases":[{"name":"api","port":8080}]}'

values: document: json.decode[any](raw)

output:
    name: document.releases[0].name
    port: document.releases[0].port
```

```sh
runcil run report.rcl --raw '{"releases":[{"port":8080}]}'
# {"port":8080}
runcil run report.rcl --raw '{"releases":[{"name":null,"port":8080}]}'
# {"name":null,"port":8080}
```

## Check one release

[release.rcl](release.rcl) checks the selected record. You declare the
field names that the input can contain. Here `name` is required and an
absent `port` gets the default 8080. An extra field or a null port fails
with `RCL6103`.

```rcl
type Release:
    name: string
    port: int = 8080

param raw: string = '{"releases":[{"name":"api","port":8080}]}'

output: raw |> json.decode[Release](at: "/releases/0")
```

The pipeline passes `raw` as the first argument. Its direct spelling is
`json.decode[Release](raw, at: "/releases/0")`.

```sh
runcil run release.rcl --raw '{"releases":[{"name":"api"}]}'
# {"name":"api","port":8080}
```

## How the same input behaves

Keep the port at 8080 and change the name in the first release.
For malformed text, supply a single opening brace.

| Input | File as `any` | File as `list[Release]` | Command, required string | Text, optional name |
| --- | --- | --- | --- | --- |
| `"api"` | `"api"` | `"api"` | `"api"` | `"api"` |
| No name | `null` | RCL6103 | RCL6104 | `null` |
| `null` | `null` | RCL6103 | RCL6103 | `null` |
| `42` | `42` | RCL6103 | RCL6103 | `42` |
| Malformed text | RCL6101 | RCL6101 | RCL6101 | RCL6101 |

These file errors occur while binding arguments (exit 2). The command
and text examples fail during execution (exit 1). Both leave standard
output empty on failure.

## Keep a YAML version string

[version.rcl](version.rcl) reads `version: 1.20`. Omitting the type
gives a number. Ask for `string` to preserve the trailing zero.

```rcl
param config: string = "version: 1.20"

output:
    number: yaml.decode(config, at: "/version")
    spelling: yaml.decode[string](config, at: "/version")
```

```sh
runcil run version.rcl
# {"number":1.2,"spelling":"1.20"}
```
