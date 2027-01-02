# Running a scenario

`runcil run` works like `go run`. It checks the scenario with the profile of
this machine, builds it into a program with the same code as
`runcil build`, and replaces itself with the program. `runcil` has no
interpreter: what `run` executes is the program that `build` would write.

```sh
runcil run hello.rcl --name World
runcil run --events json deploy.rcl --host web01
```

## Options

```text
runcil run [options] scenario.rcl [arguments of the scenario]
runcil run [options] program [arguments of the program]
```

| Option | Meaning |
|---|---|
| `--link mode` | `objects`, the default, or `merged`. Without the option, the variable `RUNCIL_LINK` |
| `--allow-local-inventory` | Allow [one explicitly local inventory host](ansible.md#one-host-on-this-computer) to run on this computer |
| `--sops-file path` | Supply every protected string from [one encrypted file](#one-encrypted-file) |
| `--no-cache` | Build into a new work directory and run the program from there. The next trim removes it |
| `--offline` | Never download a kit or a pack. `RUNCIL_OFFLINE=1` does the same |
| `--help`, `--version` | Before the path, the help of `run` and the version of `runcil` |

Everything after the path belongs to the scenario. The options that every
program has, such as `--events`, `--verbose` or `--args-file`, can also stand
before the path; `run` passes them on before the arguments of the scenario.

## Run a part of a scenario

A step, a group and a `match` step can have tags, and the command line selects
steps by them. The scenario `app.rcl`:

```rcl
param release: string

@tags(always)
exec.read "uname -s" as kernel

@tags(install, upgrade)
message "Installing $release on $(kernel.text)"

@tags(check)
group "Check":
    steps:
        message "The service answers"

        @tags(slow)
        message "The backup can be read"

@tags(never, rollback)
message "Rolling back to $release"
```

| Option | Meaning |
|---|---|
| `--tags a,b` | Run the steps that have one of these tags, and the steps with the tag `always` |
| `--skip-tags a,b` | Leave out the steps that have one of these tags. It wins over `--tags` and over `always` |
| `--list-tags` | Print the tags of the program and run nothing |

```text
$ runcil run app.rcl --release 1.4 --tags install
Installing 1.4 on Darwin
Success: 2 ok, 0 changed, 0 skipped, 0 failed in 0.0s
$ runcil run app.rcl --release 1.4 --tags check --skip-tags slow
  The service answers
ok      Check
Success: 3 ok, 0 changed, 0 skipped, 0 failed in 0.0s
```

- The steps of a group, of a `match` step and of a module have the tags of
  what holds them too. `@unit.tags(...)` at the start of a file gives tags to
  every step of the file.
- A step with `never` in its list runs only if `--tags` names a tag of that
  list. The last step of the example needs `--tags rollback`.
- A handler and a hook have no tags. They follow the step that they belong to.
- `--dry-run` with the same options shows what the selection would change.

The program ends with the status 2 before its first step in these cases:

- An option names a tag that the program does not have.
- The selection holds no operation.
- A step that would run reads the result of a step that is left out:

```text
$ runcil run app.rcl --release 1.4 --skip-tags always
runcil run app.rcl: app.rcl:7:35: RCL2012: the run reads the result of the step at app.rcl:4:1, which it leaves out: it has a tag of --skip-tags
```

A step whose result many steps read, such as `facts` or a module that only
computes its output, needs `@tags(always)` or the tags of its readers.
`runcil history` with the id of a run shows the tags of its command line.

## A network that fails during the run

An `ssh` session that loses its connection waits for its machine, 5 minutes by
default. It tries to connect again after 1, 3 and then every 10 seconds, and
the run goes on when the machine answers. The progress has a line for this:

```text
waiting for the machine of the session web: the connection was lost (up to 5m00s)
```

`reconnectTimeout` of the session sets another time, and the option
`--reconnect-timeout` sets it for all sessions of one run:

```rcl
sessions:
    web: ssh:
        host: "web01.example.com"
        user: "deploy"
        agent: true
        reconnectTimeout: 15m

web.file "/etc/motd":
    content: "Welcome\n"

web.exec ["/opt/app/bin/migrate"]:
    policy:
        timeout: 2h
```

```sh
runcil run --reconnect-timeout 30m deploy.rcl
```

- `file`, `directory`, `link` and a command with `readOnly: true` run again, up
  to three times. This needs no `policy`.
- A machine that can keep an `exec` or `sh` command lets it continue while
  disconnected. On reconnect the step collects the output and exit code
  of that same command. If the command might have started and its result
  is lost, the engine reports an unknown outcome. Even `creates` and
  `removes` cannot justify another copy of a command that might still run.
- The timeout of a command that continues on the machine keeps running.
  The timeout of a step waiting to retry pauses while reconnecting.
  The timeout of the enclosing group keeps running in both cases.
  A group deadline or cancellation ends the wait. Check the target
  before manually restarting a command with an unknown outcome.
- If the machine does not come back in time, the step fails with `RCL5304`. The
  command can still run there.
- The first connection to a machine gets only three tries, with waits of 1 and
  3 seconds, so that a wrong address fails soon. With `0s` the same holds after
  a loss, and a step runs again only if its `policy` has tries left.
- A quiet connection counts as lost after about 90 seconds. `keepAlive` of the
  session sets this.
- The run lives on this computer. No further step starts while it sleeps, and a
  closed terminal cancels the run. A run with `--remote`, in the next section,
  goes on without it.

Some commands run without this protection. If their outcome is unknown,
the engine can retry only when it is safe to repeat them, for example
with `creates` or `removes`. Otherwise the step fails with `RCL5304`.
These commands include the following cases.

- One with `stdin`, or a probe.
- Every one in a run with `--reconnect-timeout 0s`. It runs again only if its
  `policy` also has tries left.
- One on a machine without `dd`, `tee`, `wc`, a private output directory
  or a shell that leads a process group.
- One whose output is secret, on macOS. The output waits in a file on the
  machine, and for a secret one that has to be a file in memory, below
  `/dev/shm`.

The public output of a command the machine keeps waits below `/tmp` in a directory that only
its user can read. It is gone as soon as the run has it. If nobody asks for it,
the machine removes it after the command has ended and `reconnectTimeout` plus
one minute has passed. If a computer sleeps so long that the output is gone, the
step fails with `RCL5304`. The command does not start a second time.

## A run that goes on without this computer

With `--remote`, the program of the scenario runs on another machine. This
computer only starts it and shows its report. The run goes on there if the
network fails, if this computer sleeps, and if its terminal is closed:

```sh
runcil run --remote deploy@app1.example.com upgrade.rcl --release 1.4
```

`runcil` builds the program for that machine, copies it there with the `ssh` of
this computer, and starts it. The scenario then works on that machine as one
that was started there. It can also manage further machines through sessions,
if that machine reaches them.

After a lost connection `runcil` connects again, as often as it is needed. The
machine keeps the whole report, so nothing in it is missing or comes twice:

```text
ok       Stop the application (1.2s)
runcil: the connection to deploy@app1.example.com is lost, and the run goes on there. The last part of the report came 1 s ago. Trying again: Connection to app1.example.com closed by remote host.
runcil: connected to deploy@app1.example.com again after 2 min 10 s
ok       Migrate the database (1 min 48 s)
```

Ctrl+C ends only the command on this computer. It prints how to come back:

```text
runcil: The run goes on at deploy@app1.example.com.
  To see it:    runcil attach deploy@app1.example.com 2f0b22ed-9f8e-48a1-8b46-e626c197c73c
  To cancel it: runcil cancel deploy@app1.example.com 2f0b22ed-9f8e-48a1-8b46-e626c197c73c
```

- `runcil attach host` shows the run that started last on the machine, from its
  beginning, and ends with its status. This works from another computer too,
  and for 30 days after the end of the run.
- `runcil cancel host id` asks the run to end, as Ctrl+C does for a run on this
  computer.
- The program starts at most once, also if the connection is lost during the
  start.
- The files of `--args-file` and `--inventory` come from this computer. Every
  other path in the arguments is a path on that machine. Relative ones start at
  the home directory of the user there.
- Secrets come from the sources of the next section, on this computer. Without
  a source `runcil` asks for the value. It sends the values through the
  connection, and no file and no command line there has them.
- The file of `--identity-file` comes from this computer too, and `runcil` asks
  here for the passwords of `--ask-password` and `--ask-become-password`. It
  sends them like the other secrets.

The machine needs `sh` with the usual tools, and x86-64 or ARM64 with Linux or
macOS. Programs and reports are in `~/.local/state/runcil/remote`, or below
`$XDG_STATE_HOME` if the login there sets it. For root they are in
`/var/lib/runcil/remote`, and on macOS in `/var/db/runcil/remote`. Only that user
can read them. `--remote-dir` names
another directory, for example if the home directory allows no programs.
`attach` and `cancel` need the same option then. A program that was not used for
a week and a run that ended more than 30 days ago are removed at the next
start.

A restart of the machine ends the run, and `attach` says so. On a machine whose
`systemd` ends all programs of a user at the logout (`KillUserProcesses=yes`),
only root can start such a run.

### The same on this computer

`local` in the place of the host starts such a run on this computer, without
`ssh`. It is for a long scenario on a server where you are logged in: a lost
login or a closed terminal does not end it.

```sh
runcil run --remote=local upgrade.rcl --release 1.4
runcil attach local
```

- Relative paths in the arguments start at the current directory, and the
  program has the variables of your shell, as in every run on this computer.
- `run --remote=local` also takes a program that was built before.
- With `systemd`, a run can end together with the unit that started it: a
  service, unless it has `KillMode=process`, or the programs of a user, which
  end with the last logout unless `loginctl enable-linger` keeps them. `runcil`
  says so and starts nothing then. `systemd-run --scope runcil run ...` starts it
  in a unit of its own.

## Send a run to OpenTelemetry

With `--otlp` a run also goes to a collector of OpenTelemetry. The run is a trace,
and each step is a span with its title, its position, its machine and what it
changed. The texts of `message`, warnings and errors are log records.

```sh
export OTEL_EXPORTER_OTLP_ENDPOINT=https://collector.example.com:4318
export OTEL_EXPORTER_OTLP_HEADERS="authorization=Bearer%20$TOKEN"
runcil run --otlp deploy.rcl
```

- Without the option nothing is sent, also if the variables are set.
- The protocol is OTLP over HTTP, as Protobuf, or as JSON with
  `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`. There is no gRPC, whose usual port is
  4317.
- `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES` describe the sender. A
  pipeline that sets `TRACEPARENT` gets the run as a part of its own trace.
- The arguments and the results of steps are not sent, and neither is any value
  that the progress would not show. With `--verbose` the output of processes is
  sent too.
- A collector that is slow or away changes nothing in the run. The run waits for
  it at its end, for at most 10 seconds, or for the milliseconds that
  `OTEL_EXPORTER_OTLP_TIMEOUT` gives. Then a warning says what is lost.
- With `--remote` the program sends from that machine, with the variables of that
  machine.

## Secrets

Without `--sops-file`, `run` uses the first applicable source for each secret.

1. An option: `--secret-env name=VARIABLE`, `--secret-file name=path` or
   `--secret-fd name=N`.
2. The entry for the name under `secrets` in `runcil.yaml` at the root of
   the project.
3. The variable `RUNCIL_SECRET_` followed by the name.
4. A question on the terminal.

```yaml
language: 1

secrets:
  registryToken:
    env: REGISTRY_TOKEN
  deployKey:
    file: keys/deploy
  signingKey:
    command: ["pass", "show", "infrastructure/signing"]
  dbPassword:
    vault: {mount: secret, path: app/db, field: password}
  apiToken:
    command: ["sops", "decrypt", "--extract", '["api"]["token"]', "secrets.yaml"]
```

A program that `build` wrote reads no manifest, so it has only the other
three sources when it starts by itself ([Programs that were built
before](#programs-that-were-built-before)). `run` turns the entries of the manifest into options of the
program:

| Entry | Option | Notes |
|---|---|---|
| `env` | `--secret-env` | |
| `file` | `--secret-file` | A path is relative to the root of the project |
| `command` | `--secret-fd` | `run` starts the command after the build, reads its output and hands it to the program through a pipe |
| `vault` | `--secret-fd` | `run` asks the server after the build and hands the field to the program through a pipe |

A command runs in the root of the project with an empty input. A program
with a slash in its name is a path relative to the root. Its standard error
is not shown. A command that does not start, that fails, or whose output is
larger than 16 KiB ends `run` with the status 2, and the message names the
secret and the program. The value is in no argument, no variable and no
file.

`run`, `test` and `build` refuse a `runcil.yaml` that somebody else than you
and root can write, or that is in a directory that such a user can write,
such as `/tmp`. Its commands would run as you. The status is 2. Behind `sudo`,
you are the user who called `sudo`.

`vault` reads a field of a secret from an engine `kv` of HashiCorp Vault. It
needs no other program. `mount` is the path of the engine, and `path` that of
the secret in it, without `data/`. An engine of version 1 needs `kv: 1`.

| Variable | Meaning |
|---|---|
| `VAULT_ADDR` | The address of the server, such as `https://vault.example.com:8200` |
| `VAULT_TOKEN` | The token |
| `VAULT_ROLE_ID` | The id of a role of AppRole. Without `VAULT_TOKEN`, `run` logs in with it |
| `VAULT_SECRET_ID` or `VAULT_SECRET_ID_FILE` | The secret id for this login, or a file with it. A role can do without |
| `VAULT_APPROLE_MOUNT` | The path of AppRole on the server. Without it `approle` |
| `VAULT_NAMESPACE` | The namespace, if the server has them |
| `VAULT_CACERT` | A file with the certificate of your authority, in PEM. Without it, `run` trusts the authorities of Mozilla, which it carries, and those in the certificate store of the machine: the file that `SSL_CERT_FILE` names or the one of the system |

On macOS, an authority that is only in the keychain is not in that store.
Name its file with `VAULT_CACERT`.

A person logs in with `vault login`, which keeps the token in
`~/.vault-token`. `run` reads that file if there is neither `VAULT_TOKEN` nor
`VAULT_ROLE_ID`. A service or a job of CI uses AppRole: every run gets a new
token, so none has to be renewed between the runs. For another way to log in,
such as a certificate or the identity of a cloud, start a proxy of Vault on the
machine and name it with `VAULT_ADDR`. Without any token, `run` sends its
requests without one, and the proxy adds its own if `use_auto_auth_token` is
set.

`run` uses `VAULT_TOKEN` and `VAULT_SECRET_ID` for its own login. Scenario
programs and secret source commands in the manifest do not inherit
either variable, even on a run without Vault. Use a separate variable
for a secret that a local program reads with `--secret-env`.
If a command needs a credential, give the step its own secret and name
it explicitly in the command's `env`. Other settings, such as
`VAULT_NAMESPACE`, keep their usual behavior.

`run` reads all secrets before the first step, so a token that expires during
the run does no harm. It neither renews nor revokes a token. A lease is not
renewed, and an engine that makes a new secret for every request, such as the one for databases, is
no source. The message of an error names the secret, its path and the status,
and holds neither the token, the secret id nor a value.

`run` starts no command and asks no server for a secret that an option gives,
for a name that the scenario does not declare, and for `--help`, `--version`
and `--list-tags`.

A command can ask you to touch a key or to unlock a password store. So `run`
first starts the program once to check its command line. If an option is
unknown, an argument is missing or a tag does not exist, `run` reports it,
starts no command and connects to no server. It leaves this check out if the argument file or the
inventory is standard input or a pipe, which can be read only once.
With `--allow-local-inventory`, Runcil rewinds its own public argument
file after validation. Invalid options and tags still stop the run before
a command or server is consulted.

### One encrypted file

Use `--sops-file` before the source path to supply every protected string
from one SOPS YAML file. For example, after [converting a
playbook](convert.md#sops-files), run the generated source as follows.

```sh
runcil run --sops-file secrets.yaml converted/site.rcl --dry-run
```

Install [SOPS 3.10 or later](https://github.com/getsops/sops/releases/tag/v3.10.0)
to read encrypted data from standard input. The option authorizes Runcil to
start `sops` on this computer, including during a dry run.
The tool checks the arguments and matches the
public field paths to all declared secrets first. It sends the checked
bytes to `sops decrypt --input-type yaml --output-type json` on standard
input. It never uses comments to select a field. Help, descriptions,
checks, builds and conversion do not call the provider.

Use a regular UTF-8 file ending in `.yaml` or `.yml`, at most 1 MiB.
A symbolic link at the final path is refused. The reply must be a JSON
object of at most 64 KiB with exactly the required string fields. A failed
command, missing, duplicate or extra keys and empty objects stop the run
before any task. Runcil suppresses provider diagnostics and never prints
the reply. It passes the resulting JSON to the program by pipe. The object
must fit in the pipe and in 16 KiB.

This option requires at least one secret. It cannot be combined with a
prompt, a byte secret, another secret source, a single-use argument stream,
a built program or a remote destination for the program. It grants no
permission to run on a host that the inventory declares local.

### Programs that were built before

A machine can run a program that `runcil build` wrote elsewhere, for example in
CI. It needs no sources, no kit and no pack. `run` takes the program in the place
of the scenario, builds nothing and gives it the secrets of a manifest:

```sh
runcil run /opt/app/deploy --environment production
```

- The manifest is the nearest `runcil.yaml` from the directory of the program
  upward, or the one in the directory that `--project-root` names. Only its key
  `secrets` counts. An entry for a secret that the program does not have is no
  error, so several programs can share a manifest.
- `run` asks the program for its parameters and secrets with `--describe`. A
  program of another version of Runcil that does not describe itself is refused.
- The options of the program stand before or after its path. Options about the
  build, such as `--link` and `--offline`, are refused. So is `--remote`, except
  `--remote=local`.

`run` tells a program from a scenario by its first bytes, so its name plays no
role.

A service manager can also give the secrets to the program itself, without
`runcil` on the machine. systemd does it with a credential, a file that only this
service reads:

```ini
[Service]
Type=oneshot
LoadCredentialEncrypted=registry-token
ExecStart=/opt/app/deploy --secret-file registryToken=%d/registry-token
```

systemd looks for the encrypted file in `/etc/credstore.encrypted`, among other
directories. `systemd-creds encrypt - /etc/credstore.encrypted/registry-token`
writes it from standard input.

## Supplied arguments and parameter values

Use `args` for the values the caller supplied and `params` for the values
after applying defaults. Both records keep declaration order.

```rcl
param name: string
param port: int = 80

output: args
```

With `--name one`, this writes `{"name":"one"}`. Change the last line to
`output: params` to include `"port":80`. Passing `--port 80` explicitly
includes the field in both records.

## When to connect to an inventory host

A run over an inventory normally checks every selected SSH server before
it starts the scenario. This is `eager`. With the default failure limit,
one unreachable host keeps the scenario from running on any host.

Use `lazy` to prepare a machine from the controller before its SSH server
exists. Put the option before the scenario.

```sh
runcil run --inventory hosts.yaml --connect lazy site.rcl
```

```rcl
param self: Host

local.exec ["./prepare", self.name]
facts as machine
exec.read ["uname", "-r"] as release

output: [machine.output.kernel, release.text]
```

Here `./prepare` runs on the controller. It can start a VM and wait for
SSH. The first remote read, `facts`, opens the connection. The command
reuses it. Each host has its own session. A later play with a new session
opens its own connection. A skipped remote step opens none. A run with
only local work can finish while every SSH server is down.

Both modes check the arguments of the selected hosts before starting
the scenario. The same rules apply to host keys, credentials, the target
OS and privilege elevation. In lazy mode a connection failure belongs to
the first operation that needs the host. A read during a dry run can need
it too. Local work and changes on other hosts may already have happened.
The failure limit still applies. There is no rollback.

Set the project default in `runcil.yaml`.

```yaml
language: 1
inventory:
  connect: lazy
```

`--connect eager` overrides this setting for one run. These choices
apply to the wrapper that runs a scenario on each host. A program that
takes its own `Inventory` parameter controls its sessions itself and
does not accept `--connect`.

## The arguments of one host of an inventory

A run over an inventory gives each host the values in `vars` of its groups and
of the host itself. `runcil inventory args` prints them for one host and one
scenario, as an argument file. It opens no connection.

```sh
runcil inventory args --inventory hosts.yaml --host web02 site.rcl
```

```yaml
workers: 8
zone: b
```

Use it to see which value wins, or for a program that runs on the host itself
and has no inventory there:

```sh
runcil build -o site --target linux/amd64 site.rcl
runcil inventory args --inventory hosts.yaml --host web02 site.rcl > web02.yaml
scp site web02.yaml web02:
ssh web02 ./site --args-file web02.yaml
```

- The output has the values whose names are parameters of the scenario. A
  parameter of the type `Host` gets the host itself. A default is not in the
  output, because the program has it.
- A value that does not fit its parameter is the error `RCL6103`, as in a run.
- A required parameter without a value is named on standard error. The command
  still succeeds: the run on the host can get the value on its command line.
- `--format json` prints JSON. The name of an argument file with JSON has to end
  in `.json`.
- The scenario is checked with the profile `linux`, or with that of `--os`, as
  for a run over an inventory.
- The inventory is a file of Runcil. [`runcil convert`](convert.md) writes one from
  an inventory of Ansible.

## What a scenario manages

An operation that manages a thing on a machine, such as a file or a job of cron,
names it in its event `started`. The events are on standard error, and `jq` can
list the things of a run:

```console
$ runcil run --events json site.rcl 2>&1 >/dev/null | jq -c '.manages[]?'
{"kind":"file","key":["/etc/app.conf"]}
{"kind":"file","key":["/etc/hosts"],"part":true}
```

With `part`, other steps can manage the rest of the thing, here the other lines
of the file. With `--dry-run` the list has the things of a run that changes
nothing, and a name that only a real run finds out is `{"$unknown":true}`. A
name that is not public is `{"$redacted":true}`. A step that is skipped has no
event `started`, so its thing is not in the list.

## What the program gets

The program takes the place of `runcil` in the same process. It has the
process id that `runcil` had, so `SIGINT`, `SIGTERM` and `SIGHUP` reach it
directly. It inherits standard input, output and error, the terminal, the
working directory and the environment. Its exit status is the status of
`run`. The first element of its arguments is `runcil run <path>`, so its
help shows that command.

Before the program starts, `runcil` prints on standard error the
diagnostics of the check, the warnings about parts of `RUNCIL_TOOLCHAIN`, and
`Building <path>` if a build takes longer than half a second. While the bare
binary downloads a kit or a pack, it prints its name and the size so far.
Both lines appear on a terminal only, not with `--events json`, and are
removed at the end. A scenario with an error ends `run` with the status 3, an
invalid command line or `runcil.yaml` with 2, and a failed build with 1.
Standard output
holds the output of the scenario and nothing else. In a dry run it holds the
report of the dry run instead.

## Runs that no person watches

A service, a timer or a CI job starts the scenario, reads its exit status and
often starts it again. The program has a few options for such a caller.

| Status | Meaning |
|---|---|
| 0 | The run succeeded |
| 1 | The run failed or was canceled |
| 2 | The command line, an argument or a secret is wrong. Nothing ran |
| 4 | `--dry-run --exit-code`: the run would change something |
| 5 | `--dry-run --exit-code`: the dry run cannot say whether something would change |
| 6 | The machine of the program has to be restarted. Restart it and run the scenario again |

`reboot` on a remote machine restarts it and waits. On the machine of the
program it ends the run in order, with the status 6. The step needs a guard
that a restart makes false, or every run asks for a restart:

```rcl
fs.stat "/run/reboot-required" as marker

reboot when marker.output != null

message "The machine runs the new kernel"
```

A caller that restarts the machine by itself should limit the number of
restarts.

| Option | Meaning |
|---|---|
| `--describe` | Print the parameters, the secrets, the tags and the options of the program as one JSON object, and run nothing |
| `--run-label commit=abc123` | Write a label into the record of the run and into its trace of OpenTelemetry. The option can stand several times |
| `--run-handlers restart` | Run handlers that a failed run left pending: their names, their positions, or `all` |

`runcil lint` finds steps that do not work without a person. The rule
`prompt-without-default` is off by default, because a scenario for a person
asks on purpose. A project whose scenarios run from a service makes these
rules errors in `runcil.yaml`:

```yaml
language: 1
lint:
  prompt-without-default: error
  unconditional-process: error
  unguarded-reboot: error
```

## The build cache

`run` and `build` keep their programs in `build/` of the cache directory.
`runcil cache dir` prints that directory: `RUNCIL_CACHE`, else
`$XDG_CACHE_HOME/runcil`, else `~/Library/Caches/runcil` on macOS and
`~/.cache/runcil` elsewhere.

The key of a program is the SHA-256 of the text `runcil cache 1`, the
SHA-256 of the LLVM module of the scenario, the digests of the pack and of
the kit, and the link mode with the variant of the pack. The module holds
the SHA-256 of every file of the project that the program is built from,
because the record of a run names them. So each change of such a file gives
another program, also a change in a comment. For a part of
`RUNCIL_TOOLCHAIN`, the digest is the SHA-256 of its `pack.json` or
`kit.json`.

```text
build/
    ab/abcdef…/program     The program. Read and execute, for the owner
    ab/abcdef…/used        The size of the program. The time of this file is the time of the last use
    work/<random>/         One build
    lock/abcdef…           One lock file for each key that is being built
    trimmed                An empty file. Its time is the time of the last trim
```

- A second run of an unchanged scenario starts the program without a build.
  An absolute and a relative path to the same entry use the same key.
- Runs of one scenario at the same time build it once: a build holds a lock
  on the file of its key, and the other runs wait, then find the program. A
  build is published by renaming its work directory, after the program is
  on the disk, so a run never sees half a program. A program with another
  size than the one that was published is built again.
- `runcil` refuses a cache directory that another user owns or can write,
  because that user could put a program there. This holds for every command
  that uses the build cache or the toolchain in it. Set `RUNCIL_CACHE` to a
  new directory then, or remove the old one: a change of its mode keeps what
  the other user put there. `runcil` makes its directories readable by their
  owner only.

After a build that added an entry, and at most once a day, `runcil` trims
the cache. `runcil cache trim` does it at once:

1. Work directories and idle lock files older than one day are removed.
   A build that was interrupted leaves its work directory.
   A lock held by a build stays in place.
2. Entries that were not used for 30 days are removed.
3. While the entries together are larger than the limit, the least
   recently used one is removed. The limit is 1 GiB, or the size that
   `RUNCIL_CACHE_SIZE` gives, such as `512MiB`.

A trim never removes an entry that was used in the last hour.
`runcil cache clean` removes every entry. Both wait for a run that starts the
program of an entry at that moment. On macOS the system can still need
the path after it closes the lock. For a cached run, `runcil` starts the
program from a private hard link in a work directory, or a copy if the
file system cannot make the link. A cleanup can remove the entry while
that path stays in place. The next cached run, trim or cleanup after the
process exits removes the path. If the system has reused the process ID
or cannot confirm that the process is gone, the path stays until a
later check. A cleanup that waited for another cleanup leaves a newly
built replacement in place.
If the entry goes away before, `run` builds it once more. The packs and kits
stay; [`runcil toolchain clean`](build.md#the-toolchain) removes them.

```text
runcil cache dir       Print the cache directory
runcil cache trim      Trim now
runcil cache clean     Remove every entry
```
