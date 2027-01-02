# Converting Ansible playbooks

`runcil convert` turns Ansible playbooks, roles, files of tasks and
inventories into Runcil scenarios, modules and inventory files. You run it once,
read the result and then own it. It follows `spec/tool.md`, section "convert",
of the specification.

```sh
runcil convert site.yml -o converted
runcil convert web.yml db.yml -o converted
runcil convert roles/webserver -o modules/webserver
runcil convert tasks/setup.yml -o modules/setup
runcil convert site.yml inventories/production/hosts -o converted
```

A playbook brings the roles, the files of tasks and the playbooks that it
names, so they need no path of their own. A file of tasks can also be the input
itself: it becomes a module, and the variables that it reads and does not set
become parameters. It finds templates and other files next to itself, because
nothing says to which role it belongs.

A scenario can also import a role or a file of tasks without this command: see
[Using playbooks and roles of Ansible without conversion](ansible.md).

The command reads the input as data. It evaluates no expression, runs no
program, connects to no machine and needs neither Ansible nor Python. It
writes below the output directory and replaces no file there.

When a path refers to `playbook_dir`, pass the absolute directory of the
playbook on the controller. For example, for `deploy/site.yml`, use
`runcil run out/site.rcl --playbook-dir "$PWD/deploy"`. Roles use that same
directory. A playbook that another one imports has its own directory in
Ansible, and `convert` writes a scenario of its own for it. A direct run has
one value for all plays, so there `playbook_dir` of an imported playbook in
another directory is reported. The path stays out of the generated files, so a different checkout
can supply its own location. This parameter supplies text to a step. File
lookups and imports still need paths the converter can resolve at conversion.

## The result

- A play becomes a scenario file. `site.yml` with one play gives
  `site.rcl`. With several plays it gives `site-1.rcl`, `site-2.rcl` and so
  on, in the order of the plays. Each of them is a run of its own, so start
  the next one only after a run that succeeded. To go on without a host that
  failed, leave it out: `--limit '!web1'`. A run of the playbook itself does
  that with `--max-failures`: [Several plays](ansible.md).
- The name of the play becomes the summary of the file, and the hosts of the
  play are named in its description. A run over an inventory selects the
  hosts: `runcil run --inventory hosts.yaml --limit web site.rcl`.
- Every task becomes one or more steps, in the order of the source.
- What is not converted becomes a step `fail "Not converted: reason
  (file:line)"`, with the text of the task as comments above it, under the
  tags and the `when` of the task. The scenario then runs up to that place
  and stops. Where there is a form to write instead, the reason names it. With
  `register`, the step has the name too, so `r is changed` in a later task is
  converted, and a step that you write in the place of `fail` keeps its result.
  Another field of the result, such as `r.stdout`, is reported.
- Every file has its canonical text and passes `runcil check --os linux`, also
  the whole directory at once. A role that runs another role imports a file
  above its own directory, which only a project may do: the result has a
  `runcil.yaml` then, with the version of the language.
- For a play that runs over [inventory hosts](run.md#when-to-connect-to-an-inventory-host),
  keep the generated `runcil.yaml` with the scenario. It sets
  `inventory.connect` to `lazy` so that a local step can prepare the
  host before its first remote operation. To check all the selected
  servers up front, pass `--connect eager` before the scenario path.
  A [serial play](#batches-and-host-order) manages its own sessions
  and rejects `--connect`.

When the output includes `runcil.yaml`, the loader checks who can write
the manifest and its directory. In such a project `convert` creates
files with at most `0644` and directories with at most `0755`. The file
creation mask can remove more bits. Existing directories keep their
permissions. Use a new directory if the loader refuses a shared one.

The command prints one line on standard error for each place that it did
not convert, and notes about choices that you should check:

```text
site.yml:12: not converted: the module ufw is not in the basic subset
site.yml:20: note: the variable app_port became the parameter app_port
```

The exit status is 0 if everything was converted, 1 if a line says `not
converted`, and 2 for an error of the command line: a path that cannot be
read, an input that is not YAML or not a playbook, a file of the result
that exists already, or a result that cannot be written, as on a full disk.
Nothing of the result stays then, so the command can run again.

## Keywords

| Ansible | Runcil |
|---|---|
| `name` of a task | `title` |
| `when` | `when`; a list joins its conditions with `and` |
| `run_once` | Literal `false` keeps the per-host behavior. Literal `true` runs once per one-host batch (see below) or in a play naming exactly one of `localhost`, `127.0.0.1` or `::1`. Run the latter once without an inventory. A local connection alone can still select several hosts. The same rules apply to assertions and imports. |
| `loop`, `with_items`, `with_list` | `each: item in ...`; `with_items` flattens one level. A loop over `users` with `when: users is defined` becomes `each: item in users ?? []`: Ansible asks the condition first. A host task runs the selected items in order. A failure reaches `rescue` after the last item. The generated `maxFailures` is one above the item count, so even if every item fails, the whole task can finish. A task that cannot use this limit reports when it could stop early. A task with several steps for an item uses a `group` with `each`. A registered group reports whether the task changed, failed or skipped every item. The converter reports `no_log` on a group and `register` on a group that includes a command. |
| `with_subelements`, `loop` with the `subelements` filter | Iterate over pairs from a list of records and one named list field. An `each` over two nested comprehensions preserves order and duplicates. Read the parent as `item.0` and the child as `item[1]`. The lookup omits the child list from its copy of the parent. The filter keeps it. Neither changes the source. A Boolean `skip_missing` permits a missing list. A null value or a scalar still fails. A lookup needs at least one other field, all other fields required, and no `skipped` flag. Nested keys, a whole pair as a value, and computed indices need a manual step. |
| `with_dict: "{{ labels }}"` | A loop over `labels` with `dict2items`. Each item has `key` and `value`. With `when: labels is defined`, both forms use an empty map if `labels` is missing. Other conditions still apply to each pair. A fixed record keeps the order of its fields. A map gives the keys in sorted order and the report says so. A literal YAML mapping, a list of mappings or text around the expression still needs a manual step. A task with two loop keywords is reported. |
| `throttle: n` | `sharedLimit: n` on the step: at most `n` hosts run it at the same time in the whole run. A loop counts once for its host, so it stands in a `group` with the limit, and a task with several steps does too. A name that such a group binds cannot be read after it, so a loop whose `register` is read later is reported. `throttle` of a block holds for each of its tasks on its own, as in Ansible. `0` is no limit. An import, an include in a block with `throttle`, a play, a role and a computed number are reported, and so is `throttle` on `include_tasks` and `include_role`, which Ansible does not accept |
| `loop_control` | `loop_var` names the variable of `each`. `label` is left out, because it only changes what Ansible prints. The other keys are reported |
| `register: r` | the step is bound to `r` with `as`; a name that is set again becomes `r_2` |
| `notify` | `notify`, with the handlers found by `name` and by `listen`. A loop runs in a local operation. Its caller notifies the handlers once when at least one item changed and no item failed, even with `ignore_errors`. A skipped item has no effect. The caller passes ordinary inputs and the play's `HostFacts` in `args` and binds explicit secrets separately in `using`. `no_log` covers the operation call and each item. The converter reports combinations that need a previous task result, a computed secret, the package manager, `register` or `failed_when: false`. A loop over the source files of `template` or `copy` becomes a step for each file, so with `ignore_errors` or in a block with `rescue` it is reported if it notifies |
| `become: true` | the session `sudo` before every step on the host |
| `become_user: u` | a declared session `become_u: sudo:` with `user: "u"`. With `become: true` a task can also name a text parameter with a default using `become_user: "{{ account }}"`. The session reads that parameter at invocation. As in Ansible, it has an effect only together with `become: true`, and each of the two comes from the task or from the place around it, also from the play into its roles and files. See "Roles" |
| `ignore_errors` | `policy: allowFail` with a Boolean input or expression, including `"{{ ansible_check_mode }}"`. A task inherits a block or play condition and can override it with `false`. Its own variables apply when the step tests the condition. A failure still counts as failed for `register`. A condition on a loop must apply to the whole list. A group tolerates failures at the item boundary, so a failed precondition stops the current item. The converter reports a condition that depends on the item, a policy on `set_fact` or one that could let a task bypass a required step. |
| `failed_when`, `changed_when` | `policy: failedWhen` and `changedWhen`. `failed_when: false` gives `allowFail: true` too, because `failedWhen` is evaluated only after the program ran, and a program that is not installed does not run. For another condition the run ends there, and a note says so unless Ansible fails too. Where the task goes on after a failure, the result of such a program has failed and changed nothing, whatever the two conditions say: a note says so where a handler or a later task can see it |
| `retries`, `delay`, `until` | `policy: attempts` (retries + 1, 4 without retries, as Ansible tries 3 times again), `delay` (5s by default) and `failedWhen` with the opposite condition |
| `tags` of a task | `@tags(...)` before the step |
| `tags` of a block | `@tags(...)` before the group, or before each step if the block becomes a list of steps |
| `tags` of a role, an import or an include | `@tags(...)` before the invocation of the module |
| `tags` of a play | `@unit.tags(...)` at the start of the file |
| `vars` of a task or a block | the values are put into the arguments |
| `vars` of a play | a `values` block. Ansible evaluates a value where it is used: where a task sets a variable that the value reads, the converter puts the value in there. A value that reads something which only a task sets, such as `{{ found.stdout }}`, stands only where a task uses it |
| `vars_files` of a play | a plain YAML or JSON map, or an ordered list of paths to such maps. A file overrides play `vars`, and each later file overrides earlier keys. Paths are literal and relative to the playbook that declares them, including in an imported play. A file with this name below `vars/` beside that playbook comes first, as in Ansible. A path can begin with `{{ playbook_dir }}/` before the fixed name. Other expressions are reported. Paths must end in `.yml`, `.yaml`, or `.json` and stay inside the project (`--project-root` for a shared parent). Links, lists of alternative paths, and encrypted files are reported. Converted source includes the values. Use only public configuration here and pass secrets separately. |
| `check_mode: false` | `readOnly: true` of `exec` and `sh`: a dry run performs the step too. Such a step always has `changed: false`. So a command whose change notifies a handler or is read later stays a plain step, and a note says that a dry run leaves it out. The same note stands at every other step that changes the machine. Any other value of `check_mode` is reported |
| `check_mode: true` of `lineinfile` | For `state: absent`, `fs.stat` and a sensitive `fs.read` check whether at least one line matches. They never remove lines or create a missing file. The predicted change can notify a handler on every run, in preview too. Use one literal `line`, `search_string` or simple `regexp` without escapes or mode flags. Regex matches include the normalized line ending when present. A missing file reports unchanged. An existing target must be a regular UTF-8 file. Additional policies and fields such as `found` need manual work. The registered flags are available in the same scope |
| `environment` | `env` of `exec` and `sh`. Another module of a task or a block with an environment is reported; for that of a play the report has a note |
| `no_log` | `sensitive: true`: nothing shows the arguments of the step, the item of its loop and its result. On an import, a role or a block it holds for everything inside. If a variable decides, the property stands there always, with a note. A `name` of the task that shows the item of its loop is left out, because a title is public. The result is a secret for the later steps: one that shows it, or that puts it into a command, is reported. A line of the report, and the message of a `fail` step, that would name a value of such a task says only that it does not show it. See [Secrets](#secrets) for the effect on a call around the task. |
| `delegate_to: localhost` | the session `local` before the step. With `become` it is reported, also where `become` stands on the play, the role or the import. On a `block` it holds for each task in it; a file of tasks or a role in such a block is reported |
| `local_action` | An explicit `local` session, as with `delegate_to: localhost`. Use a literal `wait_for`, `file` or `copy`, for example `local_action: wait_for path=/tmp/ready timeout=5`. The older mapping form with `module: file` and its options alongside it also works. A second action, a second delegation or effective `become` needs manual work. The next task keeps its own session. |
| `block` without `rescue` and `always` | a `group` with the name of the block. A block without a name, and one whose `register` or `set_fact` is read after it, becomes a comment and its tasks, with its keywords on each of them. Ansible evaluates the condition of a block for each of its tasks: a task that sets a variable that the condition reads, also through another variable, is reported |
| `block` with `rescue` or `always` | a `group` with `on failure` and `always`; with `rescue`, `policy: allowFail: true`. If a task of the block is reported, `on failure` starts with a `fail` that ends the run when the run reaches this task, because the block did not fail in Ansible. If a role in the block fails after one of its tasks has notified a handler of the role, this handler does not run, and Ansible runs it at the end of the play. The same holds for a task before `flush_handlers` in the block. A note says so where it can happen, and the run lists such a handler as pending |
| `handlers` | `handler` declarations. Of two handlers with one name, `notify` finds the last. Ansible runs the notified handlers at the end of `pre_tasks`, `tasks` and `post_tasks`, a scenario once at its end: where another section follows, the steps since the first notification become a `group` with their handlers. The roles are one section with `tasks`. See "Handlers", and "Order" for the handlers of roles |

A variable that the playbook does not define, such as one of the inventory,
becomes a parameter, with a note. A value under `!vault` becomes a `secret`
parameter and is reported, also one of an inventory. A name that is set inside a
group cannot be read after it, and such a use is reported.

This is every keyword of a play, a role, a block and a task:

| | Keywords |
|---|---|
| Converted | `name`, `hosts` (named in the description), `vars`, `vars_files` (as above), `pre_tasks`, `roles`, `tasks`, `post_tasks`, `block`, `rescue`, `always`, `when`, `loop`, `args`, `register`, `failed_when`, `changed_when`, `retries`, `delay`, `until`, `become`, `no_log`, `gather_facts` (a scenario reads the facts that it uses) |
| In part, as the table above says | `serial: 1` as described below, `throttle` of a task or a block, `run_once` on a task or block or in a role, `check_mode` of a task (`false`), `handlers`, `listen`, `notify`, `loop_control`, `with_items`, `with_list`, `with_dict` and `with_subelements`, `become_user`, `become_method` (`sudo`), `connection` of a play (`local`, `ssh`), `delegate_to` (`localhost`), `local_action`, `environment`, `ignore_errors`, `tags` |
| Reported: nothing means the same | `any_errors_fatal`, `async`, `max_fail_percentage`, `order`, `poll`, `strategy`. Other batch sizes also need review. Check the order, batches and failure rules before running the export |
| Reported: the inventory and the sessions say it | the variables of a connection, such as `ansible_host`, `ansible_user` and `ansible_become`, in `vars`, `set_fact` and the files of a role; `port`, `remote_user`, `become_exe`, `become_flags`, `fact_path`, `gather_subset`, `gather_timeout`, `connection` of a task, `delegate_facts`, `ignore_unreachable` |
| Reported: write it by hand | `action`, `collections`, `debugger`, `diff`, `force_handlers`, `module_defaults`, `timeout`, `vars_prompt`, and the other loops `with_*` |

An explicit local task runs on the machine that runs the scenario. It does
not make the play local or authorize a local connection from inventory.
To wait for SSH on a new host, set `gather_facts: false` and put a local
`wait_for` task before the first remote operation. Otherwise gathering
facts can open the connection before the wait. Keep the generated
`runcil.yaml` when running the exported play. Passing `--connect eager`
checks the selected hosts before any local preparation.

### Batches and host order

Under the default linear strategy, a task
with `run_once: true` runs once per batch. For hosts in the order `zulu`,
`alpha`, `beta`, `serial: 2` runs it on `zulu` and `beta`. The first result
can also reach `alpha`. With `serial: 1` each host forms a batch of its own.
If the first host fails, that can end the play before the next batch.
Selecting one host with `--limit` loses these boundaries and shared results.

For one remote play with `serial: 1` or `serial: "1"`, give the converter
the original static inventory. In this example the `web` group lists
`zulu`, `alpha`, then `beta`. Both commands visit `zulu` before `beta`.

```sh
runcil run --inventory hosts.ini site.yml --limit beta,zulu
runcil convert site.yml hosts.ini -o out
runcil run --inventory out/hosts.yaml out/site.rcl --limit beta,zulu
```

The entry takes an `Inventory` and calls `site-host.rcl` once per selected
host. Run the entry. The module contains the steps for one host. Each
host finishes its handlers before the next starts. An unhandled failure
stops the play before the next session. There is no separate connection
check on later hosts. If `no_log` protects inputs, a note explains why
the per-host call also hides its arguments and unused result.

- Use the default schedule and a single literal group without children.
  The first appearance of each host in that group sets its position.
  `all` and `*` work when one flat group lists every host and no other
  group lists any host. Use the paired inventory. Convert again after
  changing the order or the group. A newly selected name with no known
  position prevents every host from starting.
- In YAML, expand merge keys (`<<`). A merge can change the first
  position of a name. The usual [inventory rules](#inventories) also
  apply to typed names and ranges.
- Set an explicit SSH user for each selected host in the inventory.
  The session uses the agent and known host keys. Supply inputs through
  the inventory and defaults. A play that needs a secret stops at
  `serial`. The converter cannot infer a secret source for each host.
  The usual options of a run through the host wrapper, such as
  `--identity-file` and `--forks`, do not apply.
- If the original inventory is absent or the order or connection is
  uncertain, the converter reports `serial`. A converted inventory alone
  cannot recover the order of the source.

Runcil orders an inventory by host name. `--forks` limits concurrent work.
`--max-failures` sets a failure threshold for the run. Neither option gives
the original batch order. Unsupported play scheduling produces a `fail`
step before the first task, including any pre-tasks. This step carries
`@tags(always)` so selecting a task by tag keeps the stop. Explicitly
skipping `always` also skips this stop. Review every reported gap before
running an export.

The stop also applies to an explicit `strategy: linear` or
`strategy: ansible.builtin.linear`. This is Ansible's default, but an
ordinary run over a Runcil inventory can advance one host to the next
task while another host is still on the previous task. Remove the
strategy line only after checking that the hosts can advance independently.
If the next task needs a result from every host, keep those stages separate.

A name that `register` or `set_fact` gave wins over the `vars` of a task and a
block, and these win over the variables of the play, as in Ansible.
A variable in a role's `vars` can read a result registered by a task in the
role. The converter reads the result where the role uses the variable,
including through other variables. A use before the first registration can
still require a parameter. Reading the variable after a second registration
uses the second result.

The converter follows literal `include_tasks` and `import_tasks` paths from a
role into shared project files. A read such as `{{ channel | default('stable') }}`
there can supply the parameter default just as it does inside the role. If a
different role gives the variable to the whole play and the converter cannot
preserve that choice, it reports the conflict.

### Indexing a list in a loop

A loop over `{{ range(0, servers | length) | list }}` can use both the position
and the value of the current element. With `loop_var: pos`, the result is
`each: pos, element in servers`. A reference to `servers[pos]` reads
`element`. A guard can skip a position. Later positions keep their original
numbers, even when two values are equal. Both names belong to this task.

The list must be a named value. The range starts at zero, ends at the
length of that list (`length` or `count`) and advances by one. The start
and step may be omitted. A different list or a computed offset cannot
use the same binding. These forms require review.

## Tags

`runcil run --tags` and `--skip-tags` select the steps as `ansible-playbook`
does. No parameter and no condition is written for a tag.

- `always` and `never` are the same tags. In Runcil, only a tag of the list
  with `never` lets the step run. So a step with `never` gets every tag that
  Ansible gives it in its own list, and the group of a block with `never` gets
  no tags.
- When nothing reads the gathered facts, the initial `facts` step inherits
  the play tags. For example, with `deploy` on the play and `prepare` on a
  delegated task, `--tags prepare` can run the task without opening SSH.
  With no play tags, gathering gets `@tags(always)` and `--skip-tags always`
  can skip it. The converter keeps the existing `always` rule for a read
  that supplies data to other steps in a tagged scenario.
- A tag whose text is no symbol gets `_` in the place of each character that
  a symbol does not have, and before a digit at the start: `stage:prod` is
  `stage_prod` and `2fa` is `_2fa`. A note names both.
- `values` has no tags, so a `set_fact` with a tag gives its value in every
  run, and a note says so. It is reported if it sets a name again, or has the
  tag `never`. Ansible leaves a `set_fact` or an `include_vars` without a tag
  out of a run with `--tags`. One note says so in a file with tags.
- The steps of `rescue` and `always` run with their block, whatever tags a run
  selects. Ansible selects each of these tasks by its own tags, so it can leave
  a cleanup out with `--tags`, and run it alone with `--skip-tags`. A note says
  so if a task in the block has a tag of its own.
- `--tags` with a tag that no step has is an error in Runcil, and so is a
  selection in which a step reads the result of a step that is left out.
  Ansible runs nothing for such a tag, and gives such a result as skipped.

These tags are reported at the line of their key: a tag that an expression
gives, a tag of a task in `rescue` or `always`, `always` and `never` of one
task together, the names `all`, `tagged` and `untagged`, two tags that get
the same symbol, the tags of `include_tasks` and `include_role`, which
Ansible does not pass down, and `never` of a play in which a task has a tag
of its own: that tag selects the task in Ansible, and here the play stays out.
The step gets its other tags.

The tags of a role, of `import_role` and of `import_tasks` stand before the
invocation of the module and pass down to its steps. So do those of
`include_role` and `include_tasks` if their `apply` has the same tags.

Ansible selects a dynamic include before it reads the tasks inside.
For example, `--tags inner` skips an include tagged `outer` even if the
include applies `outer` to a task tagged `inner`. In Runcil, either tag
would select the task. The converter reports the include and leaves out
the call if a tag below it could do this. The report names the file and
line of the tag below the include. A task tagged `always` can run even
when another tag was requested. A task tagged `never` can run on an
explicit `--tags never`. This check also applies to an include
without tags, which used to get a note. An include that passes down
`always` or covers all the tags below it needs no such restriction.
The check also covers nested modules and tasks placed directly in the
caller. Static imports have no separate selection.

A role is one module for every place that uses it, so these are reported at the place:
a role with a task that has the tag `never`, under other tags, and a role with
a task that has a tag of its own, under `never`. Ansible runs such a task for
the tags of either place.

## Values

Ansible reads a playbook with the rules of YAML 1.1 and writes values as
Python does. The converter follows both:

- `yes`, `no`, `on` and `off` are Booleans. In a text, a Boolean is `True` or
  `False`: `"debug={{ debug }}"` becomes
  `"debug=$("True" if debug else "False")"`.
- `0644` is the integer 420, and `1:20` is 80, a number in base 60. As a text
  they are `420` and `80`. `8080:80` and `08` are texts.
- `1.10` is the number 1.1. A number with an exponent needs a point and a
  sign: `1.0e+3` is a number, `1.0e3` and `1e3` are texts.
- A number with a fraction below `0.0001` or from `1e16` on is reported, also
  in an expression: Python writes it with an exponent, and Runcil with all its
  digits.
- A date with a time of day and without quotes is reported.
- In a quoted value that continues on another line, leading tabs fold
  like spaces. Use spaces to indent a block.
- `!!int`, `!!float`, `!!bool`, `!!str` and `!!null` decide the type. `!unsafe`
  makes a text of `{{ }}`, also in a list and a mapping below it. A value
  under another tag is reported.
- A merge key `<<` is replaced by the entries that it names.
- The values of `key=value` arguments are texts, so `msg=null` is the text
  `null` and `mode=644` an octal mode. Their escapes, such as `\n`, are read.
- `set_fact` with the text `yes`, `no`, `true` or `false` is reported: it is a
  Boolean before ansible-core 2.19 and a text since.
- A condition that reads a text is reported: for Jinja2, `"no"` is true.
- A backslash in a string of `{{ }}` is a backslash, because Ansible doubles it
  before Jinja2 reads the value: `'{{ "a\tb" }}'` has a backslash and a `t`.
  Double quotes of YAML read their own escapes before. In a condition and in a
  template file Jinja2 reads the escapes.
- `"{{ x }}\n"` ends with one line break in Ansible, also if the value of `x`
  ends with one. The converter knows this only for a value of the input: it
  writes `"$(x)\n"` for a parameter.
- `"{{ x }}\n"` with a number or a Boolean has no line break in Ansible 2.19 and
  later. The scenario writes it, and a note says so.

## Modules

The modules are the basic subset of `design/ansible.md`, section 2.
`ansible.builtin.` before a name is the same module. Every option that a row
does not name is reported.

A plain `user` task calls a generated [account module](#account-creation-on-alpine).
It uses BusyBox on Alpine and the native operation elsewhere. The `user` row
below also covers tasks that configure other account fields.

A path must be a whole one. Ansible puts a home directory in the place of `~`
and the environment in the place of `$HOME` in a path and in the words of
`command`, and reads a relative path from the directory where the module
runs. Runcil does none of this, so such a path or word is reported, also
where an item of a loop or the default of a parameter holds it.

A YAML integer already carries the permission bits. For example, `mode: 384`
gives `0o600` and `mode: 400` gives `0o620`, including group write. The
conversion report shows the octal value of a nonzero number given without
octal notation. A numeric mode with special bits needs explicit octal notation.
For example, the decimal number `644` would give `0o1204`, including the sticky
bit. The converter reports that value and leaves the task for review.

An octal integer such as `0400`, a string such as `"400"` and the free-form
argument `mode=400` all give `0o400`. These rules apply to literal mode
arguments. The operation must also support the requested permissions.

For a local `copy` or `template`, a directory in place of a regular
source file stops the search. If both `files/tool/` and `tool` exist,
the converter reports the directory. It cannot replace a recursive
copy with a copy of the other file. An absent `files/tool` still allows
the playbook to use `tool` beside it. The same rule applies under
`templates/` and in roles.

For a local `copy` or `template` with `mode: preserve`, the converter
reads the Unix permissions from the file that supplies the bytes. A
template uses its own permissions before rendering. The exported `file`
step records the exact mode in octal. A fresh run of the playbook reads
the current permissions. Convert again to update an earlier export.
With `force: false`, an existing destination keeps its content and mode.

Use a regular source file under the selected project. Only a missing
candidate permits trying another directory. A directory or a link in
place of a file stops the search, even if the link is broken. The
converter also reports controllers without Unix permissions, inline
content without a file and modes with special bits. To request special
bits, write the intended octal mode explicitly.

A symbolic `mode` can set the permissions of each class exactly once.
Use `u`, `g` and `o`, separately or together, or `a` for all three.
After `=`, give any combination of `r`, `w` and `x` or leave it empty.
For example, `u=rw,g=r,o=r` becomes `0o644` and `ug=rw,o=` becomes
`0o660`. Other symbolic modes are reported. A mode like `u+x` depends
on the permissions already on the machine.

For a directory, an explicit mode becomes `fullMode`. It sets all twelve
bits, including set-user-ID, set-group-ID and the sticky bit. For example,
`'2770'` sets set-group-ID and `'0770'` clears it. Leaving out the mode
leaves those bits alone. For a symbolic link, the directory branch uses
`fullMode` and the regular file branch uses `mode`.

For `file`, `copy` and `template`, a mode such as `"{{ rights.file }}"`
can read a fixed string field of a record. With
`rights: {file: "0640", directory: "0750"}`, a file gets `0o640` and
other arguments still read `"0640"`. A recursive directory change can
use `rights.directory`. Each field must give one exact permission in
octal or as a complete symbolic assignment. Only a directory can take
special bits. A copy or template must leave the owner read access.

The converter checks the value at each call of a role or file of tasks.
If the caller supplies the record, the exported module stops before the
affected step when a different value reaches that field. An open input
or an incomplete record needs manual work.

For `file`, `copy` and `template`, `mode: "{{ item.mode }}"` can read a
string field of every record in a literal loop. The option can also
stand under `args`. For example, a loop over
`[{mode: "0640"}, {mode: "0600"}]` keeps both strings and looks up
`0o640` and `0o600` for the permissions. Other arguments can still use
the original text. The field and the loop variable can have other names.

Each string must give the permissions directly, in octal or by complete
symbolic assignments. In a loop, only `file` with `state: directory`
accepts special bits. For `copy` and `template` the converter also
reports a mode without read
permission for the owner. A later run may need to read the file to
compare its contents. This rule covers loops that remain loops. See
[sources with a computed name](#sources-with-a-computed-name) for the
case where the converter first makes a separate task for each file.

| Module | Runcil | Options |
|---|---|---|
| `dpkg_selections` | `apt.hold` or `apt.unhold` | For one literal name with an optional architecture, `selection: hold` holds the installed package and `selection: install` releases the hold without installing anything. Other selections require manual conversion. To keep the new version after an upgrade, place a hold after the installation |
| `apt` with `name=version` | `apt.install` | One exact version in state `present` or `installed`. The two literal Booleans `allow_change_held_packages` and `allow_downgrade` map independently to `allowChangeHeld` and `allowDowngrade`. Both default to false, including when neither option appears in the task. Each permission covers the APT transaction, including dependencies. With a dot or a plus sign in the name, the operation checks the exact package and version in the cache before installation. An index request runs before the installation. Other uses of these permission options require manual conversion |
| `dnf` or `yum` with `update_cache` and no `name` | `exec` | `["dnf", "--quiet", "--refresh", "makecache"]`, with `--enablerepo` for each literal name in `enablerepo`. With dnf5 the module reads all metadata again, and the command does so only with `--refresh`. With dnf4 the module keeps metadata that has not expired, and the step reads it again too. The step reports no change, as the module does. A preview leaves it out, because the command writes to the cache of dnf. Ansible writes it in check mode too, and a note says so. In a preview the registered result has `rc` 0 and is not skipped, as in Ansible. dnf stops at a name in `enablerepo` that no repository has, and the module ignores it. The other options, such as `disablerepo` and `use_backend`, are reported |
| `apt`, `dnf`, `yum`, `pacman`, `package` | `package` | An explicit `apt` task selects `manager: apt.manager` from `std/apt`, also for `package.upgrade`. The converter uses the import alias if the name `apt` is taken. A generic `package` task keeps automatic selection. A literal `force_apt_get: true` selects the backend these APT operations already use. A negative or computed choice is reported. This option grants no permission to force a change. Supported arguments include `name` (one name, a list or a string with commas), `state` (`present`, `installed`, `latest`, `absent`, `removed`), `update_cache` (see [APT index updates and removals](#apt-index-updates-and-removals)), `enablerepo` of `dnf`, `yum` and `package` as `enableRepositories`. A state from a variable can be `installed` or `removed` too, if the input has this value; a run that gives it in the place of another one fails. A list from a variable that is empty by default gets the condition `len(...) > 0`, because Ansible installs nothing for an empty list and `package` needs a name. With `update_cache` the module of `dnf` still refreshes its metadata then, and a note says that the step does not. A run that gives an empty list in the place of another one fails. A version in a list of names, a pattern outside the supported APT removals, a file, a URL and a group of packages are reported, and so is an empty list in the task. An update alone becomes `apt.refresh` for `apt` and `exec "pacman --sync --refresh"` for `pacman`. `name: "*"` with `state: latest`, and `upgrade: yes` or `safe` of `apt` and `upgrade: true` of `pacman`, become `package.upgrade`; `upgrade: full` and `dist` become `package.upgrade` with `allowRemove: true`. Without `allowRemove` the operation stops if the upgrade would remove a package, also one that a package with another name replaces; `dnf`, `yum` and `pacman` of Ansible make that replacement, so the converter writes a note for `name: "*"` of `dnf`, `yum` and `package` and for `upgrade` of `pacman`. A name of `pacman` can be a group of packages. The converter cannot see that: `package` installs the packages of the group and says `changed` in every run, and it removes none of them, so a removal gets a note. `force`, `remove_nosave`, `extra_args`, `reason` and the other options of `pacman` are reported |
| `service`, `systemd` | `service`, `service.restart`, `service.reload` | `name`, `state` (`started`, `stopped`, `restarted`, `reloaded`), `enabled`. A state from a variable that can be `restarted` or `reloaded` becomes three steps, `service`, `service.restart` and `service.reload`, each with its condition. For another variable the step takes only `started` and `stopped`, and a note says so where the caller of a role can give a value. With `daemon_reload: true`, `systemd.reload` of `std/systemd` runs first. A Boolean expression such as `"{{ unit is changed }}"` guards only that reload. The service step still runs when the unit is unchanged. A literal `masked` adds `systemd.mask`. The step sets or removes the persistent mask before the service checks whether the unit is enabled or running. A mask together with a request to start or enable the unit is reported, as are `scope` other than `system` and `daemon_reexec`. `no_block: yes` is left out with a note |
| `template` | `file` | `src` (a file of `templates/`), `dest` and the options of `copy`, also for a symbolic link. `lstrip_blocks` and `trim_blocks`, here or in a first line `#jinja2:` of the template, change how the converter reads the template. The other options of that line, such as `variable_start_string`, are reported. A `dest` that ends with `/` gets the name of `src`, with its `.j2`, as in Ansible |
| `copy` | `file` | `dest`, `content`, `src` (a file of `files/` next to the playbook, copied to `files/` of the result, for `content: @embed(...)`), `owner`, `group`, `mode`, `validate`, `backup` (as `<dest>.bak` for literal and computed destinations), `follow`. A `validate` whose `%s` is not the last word becomes a command of `sh`, such as `["sh", "-c", 'exec haproxy -f "$1" -c', "sh"]`. Where `dest` is a symbolic link, `file` writes the file behind it, which is `follow: yes`; without that Ansible puts a file in the place of the link. The first `copy`, `template` or `get_url` with this difference gets a note. A `dest` that ends with `/` gets the name of `src`. This directory has to exist, and Ansible creates it: a note says so once. Without the `/` the converter cannot see that `dest` is a directory, and the step fails there. Without `mode`, a new file gets `0644` whatever the umask is, and Ansible takes the umask of the connection into account: with `077` it gives `0600`. Write `mode` where this matters. With `force: no`, or a `force` that a variable decides, a step `fs.stat` looks for the file first. Where `force` is false, a file that exists stays as it is. Such a task with `changed_when` or `failed_when` is reported, because the step that writes does not run for a file that exists. For `remote_src: true`, see [Files on the managed host](#files-on-the-managed-host). |
| `file` | `file`, `directory`, `link` | `path`, `state` (`file`, `directory`, `link`, `absent`, `touch`), `owner`, `group`, `mode`, `src` of a link. `touch` becomes a step `fs.stat`, a `file` with an empty content if nothing is there, and a `file` with the attributes otherwise. A file that exists also gets the time of now, with the command `touch`, unless `modification_time` and `access_time` are `preserve`. If a directory is there, a `touch` with `owner`, `group` or `mode` fails. Ansible gives the `owner`, `group` and `mode` of a `directory` also to each directory that it creates above it, and the step creates those with the mode `0o755`: the first such task gets a note. With `recurse: true`, a read-only `find` looks for a file or a directory below the path with another owner, group or mode, and `chown`, `chgrp` and `chmod` run if there is one. So a second run changes nothing, and a preview shows the change. It follows links, as Ansible does. A symbolic mode that changes a part of the permissions, such as `go-w` or `u=rwX,g=rX`, works in the same way, also without `recurse`. `=` also takes the set-user-ID, set-group-ID or sticky bit of its class away, as in Ansible. `s`, `t`, `+x` without a class and `g=u` are reported, and so is `default(omit)` together with `recurse`. The path has to be absolute, and with `state: file` no directory. `hard` is reported. The `owner`, `group` and `mode` of a link go to what it points to, as in Ansible, if something is there: that needs a whole path in `src`, and a relative one is reported. The converter cannot see what the path names: without `state` it writes `file`, and for `absent` a `file` with `state: "absent"`. Both fail on a directory, and then the step is a `directory`. `directory` gives the owner and the mode to the last directory only, Ansible also to the ones that it makes on the way. A `directory` whose path is a symbolic link to one fails, and Ansible accepts the link. `link` also makes a link to a path that does not exist, and Ansible fails there without `force` |
| `lineinfile` | `file.line` | `path`, `line`, `regexp` as `pattern`, `search_string` (escaped into `pattern`), `state`, `create`, `owner`, `group`, `mode`, `validate`, `insertafter: EOF`. If `regexp` does not find the new line, the pattern is `(?:regexp)\|^the new line$`, so that the second run finds it. Flags such as `(?i)` move to the start of the pattern and hold for the new line too. If the pattern finds several lines, the step fails, and Ansible replaces the last of them: a note says so once. `state: absent` fails for a file that does not exist. A line with a line break, other places, `backrefs` and `backup` are reported |
| `blockinfile` | `file.block` | `path`, `block` (an empty one is reported), `marker` (Ansible's marker is written out, so the blocks that Ansible wrote are found; the step fails for a file with only one of the two markers), `state`, `create`, `owner`, `group`, `mode`, `validate` |
| `replace` | `generated/replace.rcl` | `path` (also `dest`, `destfile` or `name`), a fixed `regexp` and a fixed `replace`. Omitting `replace` removes each match. See below for the supported patterns |
| `command` | `exec` | the command line, `cmd`, `argv`, `chdir` as `workdir`, `creates`, `removes` (a pattern such as `app-*` is reported), `stdin`. A word that a line would have to escape makes the command a list of words. See "Values in commands" for the insertions |
| `shell` | `sh` | the script, `cmd`, `chdir`, `executable` as `shell`. `sh` stops a script at the first command that fails, and Ansible goes on: a script of several commands without `set -e` gets the line `set +e`, also where they stand in `$(...)` inside of quotes. With `creates` or `removes`, and for some values, it becomes `exec ["/bin/sh", "-c", script]`: see "Values in commands" |
| `user` | `user` | `name`, `uid`, `group`, `groups`, `append`, `comment` as `description`, `shell`, `home`, `system`, `state`. A text replaces the whole account description, including any commas. An empty string clears it. An omitted or null value leaves it alone. The home directory of a system account is made by Ansible and not by `user`: a note says so, unless the task has `create_home: no`. For another account `create_home: no` is reported. `remove` and `force` of an account that goes become the command `userdel` with these flags. `password` takes a hash, as in Ansible: a step compares it with `/etc/shadow`, and `chpasswd -e` sets it if it differs, or with `update_password: on_create` only for a new account. An empty text, or one with a colon or a line break, fails before the account is made. Any other text that is no hash is set as it is, as in Ansible, and nobody can log in with it: a note says so if the playbook has the text. If a run stops between the account and its password, `on_create` does not set it later, and a note says so. The hash goes through standard input, so no list of processes shows it. The filter `password_hash` is reported, and so are an empty password, `password_lock` and `generate_ssh_key` |
| `group` | `user.group` | `name`, `gid`, `system`, `state` |
| `authorized_key` | `openssh.authorizedKey` of `std/openssh` | `user`, `key` (one key; a URL is reported), `state`. `exclusive` and `manage_dir: no` are reported |
| `deb822_repository` | `file` under `/etc/apt/sources.list.d` | a present repository with a lowercase name of letters, digits and hyphens, `uris`, `suites`, `types`, `components`, `architectures`, `enabled` and `mode`. URIs and suites can use the distribution release. An absolute `signed_by` path refers to a keyring that must already exist on the target host. Only a literal `file` lookup embeds an armored public key in the scenario. Conversion checks the boundaries of that public block. Verify the key before use. A key URL is reported. The step leaves the package index alone |
| `apt_repository` with `signed-by` | Private [source editor](#apt-source-entries-with-a-keyring) | One keyring, optional architecture, `filename`, `mode`, `state`, `update_cache`, `update_cache_retries` |
| `apt_repository` without `signed-by` | `apt.repository` of `std/apt` | `repo` (`deb [arch=...] url suite components`, where each part can have insertions), `filename` as `name`. A `repo` that is one variable is reported, and so is one with insertions in a loop. Without `filename` the name comes from the URL, the suite, the components and the architecture. Two repositories with one `filename` are two entries of one file in Ansible: a note says that the second step replaces the first. The next `apt` step refreshes the index, as `apt_repository` does, unless the task has `update_cache: no`. The file is `<name>.sources`: remove the `<name>.list` that Ansible wrote |
| `yum_repository` | `yum.repository` of `std/yum` | `name`, `baseurl`, `description`, `gpgkey`, `gpgcheck`, `enabled` |
| `get_url` | `net.download` | `url` (`http` or `https`; an address with another scheme, such as `file`, is reported here and for `uri`), `dest` as `to`, `mode`, `checksum` (`sha256:` only), `url_username`, `url_password`. `force: true` sends `Cache-Control: no-cache`, as Ansible does. Without `force` or a checksum Ansible asks only for a newer file and can keep one that was edited on the machine. The step replaces it, and a note says so. An explicit `force: false` therefore needs a checksum. A loop over fixed records can supply `mode: "{{ item.mode }}"` and `checksum: "sha256:{{ item.digest }}"`. Every value must be public and known, with ordinary permission bits and 64 hexadecimal digits for each digest. The file is fetched and compared every time, unless it has the checksum. A preview sends no request, where Ansible sends `HEAD`. `owner` and `group` become a step `file` behind it. A `dest` that ends with `/` gets the name at the end of the URL, with a note. Without the `/` it is the path of the file, as for `copy`. A symbolic link at `dest` stays, as for `copy` |
| `uri` | `http.get`, `http.post`, `http.put`, `http.patch`, `http.delete` | `url`, `method`, `status_code` as `expect` (200 without it, as in Ansible), `body`, `body_format` (`raw` or `json`), `headers` (a mapping with literal names and text values, which may use secrets), `url_username`, `url_password`. With `body_format: json`, a string goes through as written. Other supported data becomes JSON. When the body reads a string parameter of a role, pass a plain YAML string to that role. The converter reports a different type before turning it into text. Spacing and escapes can differ. Use literal string keys in mappings. A JSON request gets `Content-Type: application/json` unless the task sets that header |
| `getent` | `exec.read` | An unconditional `passwd` lookup by account name. `ansible_facts.getent_passwd[user][4]` or `ansible_getent_passwd[user][4]` reads its home directory with the same key. The key can be a text literal or a string variable. The target must have `getent`. A missing or mismatched entry stops the run, including a dry run |
| `find` | `exec.read` | Search one absolute directory in traversal order with GNU `find` on the target. `path` or `paths`, a file or directory `file_type`, `hidden`, `depth: 1`, literal basename `patterns` and `excludes` with `*` as the only wildcard. The root can be a link. Entries that are links are skipped. The result gives `matched`, `files \| length`, `files \| map(attribute='path')`, and `item.path` in `loop`, `with_items` or `with_list` over `files`. An empty result runs no iterations, even without a `when` guard. A missing directory gives no paths. Reading paths needs a completed, public search. Dot segments, repeated slashes and commas in paths, recursive searches, age, regex, metadata and whole records are reported. A traversal error or U+FFFD in a returned path stops the search so no partial or incorrectly decoded path reaches another task |
| `stat` | `fs.stat` | `path`. A read of `issock`, `uid` or `gid` also needs GNU `stat` on the target. For an existing path, one `exec.read` gets its file type, numeric owner and group and four-digit mode. Like `fs.stat`, it examines a final symbolic link itself. A task policy on this combination is reported |
| `slurp` | `fs.read` | `src` |
| `debug` | `message` | `msg`, `var`. The result of a command shows its output, a list and a mapping their JSON |
| `fail` | `fail` | `msg` |
| `assert` | `fail` with the opposite condition | `that`, `fail_msg`. See "Assertions" |
| `pause` | `sleep` | `seconds`, `minutes`. A prompt is reported |
| `wait_for` | `net.check`, `fs.stat` or `sleep` | `host` and `port` for a port that opens, `path` for a file that appears or, with `state: absent`, goes away. A link counts as a file even if it points nowhere. `timeout`, `sleep`, `delay` and `connect_timeout` are literal numbers, and become the policies of the step. The time of `delay` is a part of `timeout`, as in Ansible, and a task that has no time left after it is reported, because it always fails. A task without `port` and `path` only waits. A port that closes, `drained` and `search_regex` are reported. `msg` is left out, with a note |
| `set_fact` | `values` | The converter leaves out `ansible_python_interpreter`. If no variables remain, it omits the block. It reports a loop or `cacheable`. With a condition the value is `x if condition else y`, where `y` is the value from before, or null. `when: x is not defined` becomes `x ?? value` |
| `include_vars` | `values` | one file, or one that the system chooses. See "Variables of the system" |
| `meta` | a `group` with handlers | `flush_handlers`, `noop`. See "Handlers" |
| `setup` | `facts` | without options |
| `reboot` | `reboot` | without options |
| `sysctl` | `sysctl.value` of `std/sysctl` | `name`, `value`, `sysctl_file` as `path` (`/etc/sysctl.conf` without it), `state`, `reload` and `sysctl_set` as `apply`. The step gives the kernel this one value if it has another one, and only that and a change of the file count as a change. Ansible loads the whole file after each change of it, also for the other keys in it. The other lines of the file stay as they are, and Ansible removes the spaces around their `=`. `ignoreerrors` is reported |
| `ini_file` | `ini.option` or `ini.section` of `std/ini` | `path`, `section`, `option` as `name`, `value`, `allow_no_value`, `no_extra_spaces` as `separator: "="`, `state`, `create` (the directory must exist, and Ansible makes it), `owner`, `group`, `mode`. Without `option` the step is `ini.section`. A line that has the value stays as it is, also with other spaces around its `=`. A new option gets a line of its own, and Ansible writes it over a line such as `;name = value`. The step fails if the file has the section twice, or the section has the option twice. `values`, `exclusive: no`, `section_has_values` and `backup` are reported |
| `git` | `git.checkout` of `std/git` | `repo`, `dest` as `to`, `version` as `ref`, `update`, `force`, `depth`, `recursive` as `submodules`, `key_file` as `identityFile`, `accept_newhostkey` as `acceptNewHostKey`. `accept_hostkey` becomes the same, with a note: a key that has changed is not accepted. An update leaves `HEAD` detached, and Ansible leaves it on the branch. The other options, `clone: no` and a `version` that starts with `refs/` are reported |
| `community.crypto.openssl_privatekey` | `tls.privateKey` of `std/tls` | `path`, `owner`, `group` and an explicit `mode` of 0600 or 0640. The key is a 4096-bit RSA key. The run stops on an incompatible key |
| `community.crypto.openssl_csr` | `tls.request` | `path`, `privatekey_path`, `common_name` for one DNS name, `owner`, `group` and an explicit `mode` of 0600, 0640 or 0644 |
| `community.crypto.x509_certificate` | `tls.selfSigned` | `provider: selfsigned`, `path`, `privatekey_path`, `csr_path`, `selfsigned_not_after` in days such as `+90d`, `owner`, `group` and the same modes as a request |
| `community.docker.docker_compose_v2` | `compose.project` or, with `state: restarted`, `compose.restart` of `std/compose` | `project_src`, `files`, `project_name` as `name`, `profiles`, `services`, `cli_context` as `context`, `pull`, `remove_orphans` as `removeOrphans`, `state` (`present`, `absent`, `restarted`). With `project_name` and without `files`, Compose does not read the files in Ansible, so `state: absent` gives `removeOrphans: true`. The notes say what else differs: containers of `docker compose run`, services of other profiles, and what a restart covers. The step needs Compose 2.29 or later, and one of the usual names for a project without `files`. `state: stopped`, `recreate` other than `auto`, `build` other than `policy`, `dependencies: false` except for a restart, `remove_volumes`, `definition`, `env_files` and the other options are reported |
| `mount` | `mount.point` of `std/mount` | `path`, `src` as `source`, `fstype` as `type`, `opts` as the list `options`, `dump`, `passno` as `pass`, `fstab` as `table`, and the states `mounted`, `present` (`apply: false`), `absent` and `absent_from_fstab`. The directory stays with `absent`, and a note says so. The step fails if another file system is mounted at `path`. Swap space (`path: none`, `fstype: swap`) with the states `present` and `absent` becomes a `file.line` for the table. The other states, `boot: no`, `backup` and `opts_no_log: yes` are reported: write `no_log: true` for the task instead |
| `postgresql_user` | `postgres.role` and `postgres.password` of `std/postgres` | `name`, `state`, `role_attr_flags` as `superuser`, `createDatabase` and the other attributes, `conn_limit` as `connectionLimit`, `password` as a second step, `login_db` (formerly `db`) as `adminDatabase` on both steps, `login_host` or `login_unix_socket` as `host`, `login_port` as `port`, `login_user` as `user` (`postgres` without it, as in Ansible). A role that exists and cannot log in can do so after the step, and Ansible leaves that alone. `login_password` is reported: `psql` reads a password from `.pgpass`. So are an empty password, `expires`, `comment`, `configuration`, `priv` and `fail_on_user: no` |
| `postgresql_db` | `postgres.database` of `std/postgres` | `name`, `state` (`present` and `absent`), `owner`, `encoding`, `lc_collate` as `collate`, `lc_ctype` as `ctype`, `template`, `maintenance_db` as `adminDatabase` and the connection as above. `tablespace`, `conn_limit`, `comment`, `force` and the other states are reported |
| `postgresql_privs` | `postgres.connect` of `std/postgres` | `type: database`, `privs: CONNECT`, `state: present` or no state. One named role in `roles` gets a direct grant on `login_db` (also `database` or `db` from earlier collections). An explicit `objs` may select another single literal database. The session still uses `login_db` as `adminDatabase`. The other connection options work as for `postgresql_db`. If it refuses the connection, the grant fails. No lists, implicit roles, grant options or revocations. Each item of a loop is checked as well, so a loop with `PUBLIC` is reported before it grants anything, unless the condition of the task tests the item |
| `mysql_user`, `mariadb_user` | `mysql.user` and `mysql.password` of `std/mysql` | `name`, `host`, `state`, `priv` as `grants`, `password` as a second step, `login_host` as `server`, `login_port` as `port`, `login_user` as `login`, `config_file` as `optionFile`. A `priv` without `*.*` takes away the rights on the whole server, so the step names `*.*` with an empty list. Ansible also takes away the rights on every other object, and the step does not: a note says so. `_` in the name of a database is a pattern in Ansible, and stands for itself in the step. `login_unix_socket` is left out, with a note. A `priv` that a variable decides, `%` in the name of a database, rights on columns and routines, `append_privs: yes`, another `update_password` than `always`, `encrypted: yes`, `plugin`, `tls_requires`, `resource_limits` and `login_password` are reported |
| `mysql_db`, `mariadb_db` | `mysql.database` of `std/mysql` | `name` (a step for each name of a list), `state` (`present` and `absent`), `encoding` as `characterSet`, `collation`, and the connection as above. `utf8` becomes `utf8mb3`, which is what the servers read. Ansible gives both only to a new database, and the step also changes them for one that exists: a note says so. `dump` and `import` are reported |
| `hostname` | `system.hostName` of `std/system` | `name`. `use` is left out: the step writes `/etc/hostname` and the kernel itself. A name with other characters than letters, digits, `-` and dots fails. Ansible also changes the facts, and a scenario reads them once: a note says so |
| `timezone` | `system.timeZone` of `std/system` | `name`. The step makes the link `/etc/localtime` and needs no systemd. `hwclock` is reported |
| `cron` | `cron.job` of `std/cron` | `name`, `minute`, `hour`, `day`, `month`, `weekday`, `special_time`, `job`, `user`, `state`. The step has `marker: "#Ansible: "`, so it finds the entries that Ansible has made, and a job does not run twice. `cron_file`, `env`, `disabled` and `backup` are reported |

`apt_key` is reported: give the key to `apt.repository`.

For `community.docker.docker_compose_v2`, a comma in a string separates
file, profile or service names. Spaces belong to each name. For example,
`files: 'first.yml, next.yml'` looks for a second file whose name starts
with a space. Write a YAML list to keep a comma inside a name. The converter
reports a known empty name. A run rejects one supplied later. For a Runcil
parameter of type `list[string]`, supply each name separately. A comma in
one of its elements is part of the name.

When `files` is omitted or empty, Ansible checks the project directory and
the default Compose file names even during `--check`. It stops if the
directory or file is missing. Runcil can still show the plan during
`--dry-run` when an earlier task would create them. Conversion notes this
difference and reports `check_files_existing: false` when the file list
can be empty.

`replace` changes all matches in an existing UTF-8 file. For example,
`regexp: '^(option=)old$'` with `replace: '\1new'` updates every matching
line. The generated module reads the target of a link, keeps the link and
preserves file permissions. It hides the contents during the read and the
write. As in Ansible, CRLF and CR count as LF when matching. A change writes
the result with LF. With no change the original bytes stay in place.

Line anchors work on each line. A dot skips line feeds. The converter
translates Python white space (`\s` and, outside brackets, `\S`), numbered
groups such as `\1` or `\g<1>`, a literal backslash, `\n` and literal dollar
signs in the replacement. It reports patterns that can match empty text,
Unicode word or digit classes, word boundaries, unsupported flags, lookaround
and other expressions outside the shared subset. Templates in either text
argument, a restricted section (`before` or `after`), backups, validation
and changes to file attributes need a manual step.

A new file in a directory with a default ACL gets that ACL, as from every
program that creates a file there. Ansible moves the file there from another
directory, so it has none.

### Account creation on Alpine

A plain `user` task to ensure an account exists becomes a call to
`./generated/account.rcl`. The module travels with the export. An explicit
`state: present`, `system: false` or `create_home: true` has the same effect
as leaving it out. The module checks the system in the session of the task.
Outside Alpine it calls the native `user` operation.

On Alpine the module checks `getent passwd` and calls
`/bin/busybox adduser -D` only for a new account whose home path
`/home/NAME` does not exist. BusyBox creates both the group entry and
the home directory with the target's defaults (for example, mode `02755`).
The name must start with an ASCII letter or underscore, followed by ASCII
letters, digits, underscores, dots or hyphens and an optional final `$`.

Review the conversion note before running the result. BusyBox can take
ownership of an existing directory and change its mode. If an account is
missing but its home path exists, even as a dangling link, the module stops
before calling BusyBox. It also stops if an existing account needs a missing
home created. The placeholders `/nonexistent`, `/dev/null` and `/var/empty`
are exempt. No operation changes the mode of an existing account's home.
Keep the parent directory under administrative control during creation.

Other `user` tasks and `group` tasks use the native operations, which use
shadow on Alpine. For accounts, compare the account fields and home permissions
with the BusyBox result. For groups, compare automatically assigned group IDs.
The converter gives a separate note for each kind of task.

### APT source entries with a keyring

A `deb` line with one `signed-by` path and optionally one `arch` becomes a
call to `./generated/apt-source.rcl`. This module travels with the export.
The native `apt.repository` operation still owns a whole deb822 file.
Keep the keyring on the target. Neither conversion nor the source edit
reads the key, fetches one or installs one. APT itself checks signatures
when updating the index.

The module searches the main list and the visible `*.list` files in
`/etc/apt/sources.list.d`. It enables a matching commented entry in place.
If the entry is missing, it appends it to `<filename>.list`. Without
`filename`, the URL determines the name. `state: absent` removes only an
enabled match, removing the file if the last line goes away. Matching
compares the source text, including option order, before a trailing comment.
Blanks other than spaces and tabs count as text: if the line in the file ends
with a no-break space, the module adds the entry a second time, and Ansible
does not.
Unrelated lists are left alone even when Ansible rewrites them.

Use single spaces between fields, an HTTP, HTTPS or absolute `file:///`
URL without credentials, one absolute `.asc` or `.gpg` path and a simple
filename. For a flat archive use a suite ending in `/` and no components.
`convert` and `check` report a line that breaks these rules with every value
that the input has for its variables. An empty value does not count: a caller
can replace the default of a role, and a condition can leave the task out. The
module checks the line of the run and stops before it changes anything. One
variable can hold several components, and an empty one at the end of the line
is left out, as in Ansible. An empty one before another component stops the
run, where Ansible writes two blanks.
Keep source files regular, root-owned and free of hard links. The module
stops on ambiguous matches, nonstandard APT paths or unsupported modes.
Use `0600`, `0640` or `0644`. Appending a new entry honors an explicit
`mode`. Otherwise the module keeps existing permissions or applies the
target's creation mask to `0666` for a new file. Give an explicit mode
if the result would allow other users to write the source.

The name from the URL differs from the one of Ansible only if the host is
the word `deb` or `deb-src` and no path follows. The module asks for a
`filename` there.

After an edit the module calls `apt.refresh` immediately unless
`update_cache: false`. It needs a package list in `/var/lib/apt/lists`
afterward, as a regular file. For a `file:` archive APT can put a link to
the list of the archive there, and without any source there is no list. The
step fails in these cases and takes the edit back, so use
`update_cache: false` for them. Preview predicts the edit and leaves the index alone.
A failed refresh restores the earlier contents if they still match the
edit, then reports the failure. Run only one editor at a time. The update
lock covers the index. It does not serialize edits to source lists.
`update_cache_retries` sets the number of attempts, five by default.
The conversion report notes the two-second retry interval, which differs
from Ansible's randomized backoff, and the status record described below.
An explicit retry delay limit is unsupported.

### APT index updates and removals

Explicitly requesting an APT package can change whether it survives
`autoremove`, even when its installed version already matches. After a
successful named install or upgrade the converter runs `apt-mark manual`
on exactly those names in the same session. As in Ansible this does not
change the registered result or notify handlers. It leaves holds in place
and never runs in preview. An absent package request, a whole-system
upgrade and a generic `package` task do not add this step. The managed host
needs `apt-mark` for named APT installs. Tasks that override failures,
retries or check mode across required steps need manual conversion.

A standalone `update_cache: true` becomes `apt.refresh`. A positive
`cache_valid_time` in seconds implies an update even with `update_cache: false`.
For example, 3600 becomes `maxAge: 1h`. Zero only requests an update when
`update_cache` does. A computed age must have an unambiguous update condition
and fit a nonnegative Runcil duration.

A named package can already be current when an update is due. The converter
therefore puts the requested index check before the package operation. Only
the package result determines its registered change and notifications. An
unconditional refresh on `package.upgrade` already runs before planning. A
positive age limit on an upgrade uses a separate check. The converter reports
a limit after a repository change, a selection that may be empty with a
separate refresh, and failure handling or retries that could allow the
transaction to continue after the check failed. A task that needs the two
steps also rejects a per-task `check_mode` override. It cannot safely run
a real update during a preview or just one of the two steps.

**Additional file on the managed machine.** Each conversion that uses
`apt.refresh` prints a note. An actual update writes a private record at
`/var/lib/apt/runcil-refresh` before contacting the mirrors. A failed mirror
stops the operation even if APT could use a partial result. The next check
retries a pending update. Preview reads the index and any existing record
without writing either.

A successful update can leave no lists after the last source is removed.
A local `file:` archive can leave a symbolic link. Both results count as
success. A standalone refresh reports a change when a package or source
list appears, changes or disappears. The record alone never counts as a
change. With an empty index or any linked list, Runcil asks APT again
on every call, even with a positive `cache_valid_time`. Only a nonempty
index of regular lists can satisfy a later age check. This includes a
successful response with no changes to those lists. The operation requires
GNU file and date utilities, `flock`, and APT with `--error-on=any`.

For `state: absent` or `removed`, a literal `purge` or `autoremove` option or a
supported wildcard selects `apt.remove`. The two options are independent and
default to false. Use ordinary package names or a fixed prefix ending in
`-*` with an optional literal suffix. A computed list of strings, including
the output lines of a command, is checked by the operation before removal.
An empty computed list skips the operation. The converter rejects
`autoremove: true` on such a list and rejects an index update combined with
these removals.

An explicit `autoremove: true` without names or an index request becomes
`apt.removeUnused`. It can purge residual configuration only when requested.
For `upgrade: dist` with `autoclean: true`, Ansible returns after the upgrade.
The converter reports that behavior and emits no extra cache cleanup.

### Files on the managed host

For `copy` with `remote_src: true`, both `src` and `dest` are absolute
file paths on the same host. The converter keeps the source out of the
project. The generated `fs.stream` supplies the bytes to `file` in that
session. This also works for binary files. The target needs `test` for the
readability check. Preview uses `cmp` and `find` to predict replacement
of an existing file. Application uses the result of `file` itself. The
converter reports the restriction to regular files. A missing or unreadable source, a symbolic link or a
directory stops the task before the write.

Give an explicit mode or `mode: preserve` to take the source permissions.
For replacement, give both `owner` and `group` to make the destination
identity unambiguous. With `force: false`, an existing regular file keeps
its bytes and attributes. The source must still be readable. The converter
reports recursive copies, a computed `force`, `backup`, `validate`, link
handling, and policies that could continue after a failed check.

### Secrets

What the converter computes from a secret is a secret too, such as
`{{ token | length }}`, a text with `{{ token }}`, and `stdout` and `stderr` of
a command that has the token in its `environment`. Runcil protects a secret in
the `content` of a file, in a template, in `env`, and in the address, the body
and the password of a request. A task with a secret in any other option is
reported, because a run shows the option. That holds for the `line` of
`lineinfile` and the `block` of `blockinfile`: write such a file as a whole,
with `copy` or `template`.

If a task with `no_log` reads or sets a value passed as an ordinary
argument, the converter marks the enclosing module call `sensitive: true`.
This holds for forwarded arguments and for a value that the caller passes
under another name. A note names the affected arguments. It explains that
the call hides **all** its arguments and its result, including in
`--events json`. A secret bound with `using` already has its own protection.

A later step can still use the result in a protected place such as the
content of a file. The converter reports a public use, such as a message
or a command line, at that step. To publish an unrelated result, move the
protected task into a separate module. Keep actual secrets out of the
source files. Visibility during a run does not encrypt the input or the
generated source.

#### SOPS files

For one play, the first pre-task can be `community.sops.load_vars` with
only a literal `file` relative to the playbook. Convert the playbook on
its own or with one explicitly local inventory. The converter reads the
public field names from a SOPS YAML file.
It never calls SOPS, verifies the MAC, or writes the encrypted values into
the program. The caller must supply the corresponding authenticated values
from a trusted source at run time. To use the encrypted file itself, give
[`--sops-file`](run.md#one-encrypted-file) before the path to the playbook
or converted source.

An encrypted string such as `registry_token` becomes a required secret of
the same name. To provide it from a protected file, pass
`--secret-file registry_token=/run/secrets/registry_token` when running the
program. The generated source lists the original field path beside each
secret. Keep filenames, keys and record labels public.

A dictionary of records with encrypted string fields can feed a `copy`
loop over `{{ agents | dict2items }}`. Use `{{ item.key }}` as the public
label and a single field such as `{{ item.value.client }}` as the entire
`content`. The converter preserves the order of the records. For the label
`north`, supply `sops_agents_north_client`. A period in a label becomes
`_dot_` and a hyphen becomes `_dash_`. The converter rejects collisions.
A label can contain ASCII letters, digits, periods, underscores and hyphens.

Convert again when the set or order of records changes. Changing a value
only requires a new input. The converter reports mixed plaintext, alternate
paths under `vars/`, links, parent paths, a conflicting name in `vars_files`, a conditional load,
a registered loop result or a loop of more than 32 records. A file must
contain a SOPS metadata block with an encrypted MAC. The structural check
does not establish that the ciphertext can be decrypted.

### TLS files

The three operations run on Linux with OpenSSL 3. Use absolute paths in
trusted directories. Only the paths and the desired attributes go into a
program. The machine makes the key and keeps it across name changes.
An existing key of another kind or size stops the run, even when the
Ansible collection would regenerate it. An expired certificate also stops
the run. Replace such files separately after checking their use.

A dry run cannot check a certificate against a request that does not yet
exist. On a new machine it reports this failure and leaves the files
absent. A dry run after the first application checks the whole chain.
Key contents, passphrases, other providers and additional options require
a manual step. The converter leaves the source of a rejected task with
a key or passphrase out of its comments.

### Values in commands

`command.argv` takes a list. A template can give the whole list, as in
`argv: "{{ ['worker', 'one argument'] + (flags if verbose else []) }}"`.
Runcil passes each string as one argument, even an empty string. It runs
the program directly. Give the argument values in full, since Runcil does
not expand a home directory or environment variables in them.

Ansible puts the text of a value into the command first. Then `command`
splits the line at the white space outside of quotes, and `shell` gives the
text to the shell. In Runcil an insertion is one word, whatever its value
holds. The converter knows the texts that the input gives for a value: that of
a variable of the play, the default of a parameter, and the items of a loop
with their fields. It tries each of them in its place in the line, and an
insertion stays only where it gives the words of Ansible.

The converter follows the text through `lower`, `upper` and `trim`.
For example, if `label` is `openSUSE Leap`, an unquoted
`{{ label | lower }}` in a command gives two words, `opensuse` and `leap`.
Double quotes around the insertion or a single entry in `argv` keep the
space inside one argument. Conversion reports `--os={{ label | lower }}`
when splitting the value would also change a word that contains a prefix.

| The texts that the input gives | `command` | `shell` |
|---|---|---|
| each is one word in its place, such as `web`, or `a b` between quotes | `$x` | `$x` |
| one text of a variable of the play, such as `opts: "-a -b"` or an empty one | the text in the place of the variable | the text in the place of the variable |
| several words with single spaces | `$(split(x, " "))` | `exec ["/bin/sh", "-c", script]`, where the value is a part of the script as in Ansible |
| an empty text, other white space, a default with several words | `$([w for w in regex.split(x, '\s+') when w != ""])` | as in the row above |
| quotes, a backslash, or several words inside of a longer word | reported | as in the row above |
| a home directory or a variable of the environment, such as `~/a` and `$HOME` | reported | as in the row above |

A note says once for each variable of a file that Ansible would read the
spaces and quotes in its value, if the input does not give all its texts: a
run or a caller of the role can give another one. Numbers,
Booleans, facts and names of hosts have no such note, because their text is
one word. A `command` that is only such a variable is reported, and a `shell`
that is only one becomes `exec ["/bin/sh", "-c", x]`. To give several
arguments in a parameter, declare it as `list[string]`: `exec` makes a word of
each element, and the converter does so for `{{ list | join(' ') }}`.

**Assertions.** `assert` becomes a step `fail` with the opposite condition.
With `fail_msg` there is one step for all conditions. Without it each condition
gets a step whose text names it: `fail "Assertion failed: port > 1024"` with
`when: port <= 1024`. `quiet` and `success_msg` are left out.

An assertion message such as `"Expected one of {{ choices }}."` can
insert a list of strings. For example, two choices appear as
`['stable', 'canary']`. The step quotes each string, even one that
contains a comma or a line break. Control characters use JSON escapes.
The message itself must be text. The converter reports other element
types and values that a run must keep secret.

A condition that the types and the values of the scenario make true needs no
step, and a note lists it: `port is defined`, `port is number` and `port is not
none` hold for every value of `param port: int`. The tests `string`, `boolean`,
`number`, `integer`, `float`, `mapping`, `iterable` and `sequence` are converted
only there, and they give a variable its type. So a run that does not give the
variable, or gives a value of another type, stops before its first step. That
also happens where a condition of the task would skip the assertion.

When a role checks a plain default with `is string`, `is boolean`,
`is integer`, `is float` or `is mapping`, the converter checks each
call before it adapts the arguments. For example, a caller cannot pass
the number `123` to a role that checks for a string. This holds even
when the assertion is the only task.

`register`, `notify`, `ignore_errors` and the other keywords that read or change
the result of an assertion are reported.

**Variables of the system.** `include_vars` with a literal name becomes a
`values` block. In the usual form the name holds the family or the distribution
of the system, and each variable becomes a `match` over the fact:

```yaml
- include_vars: "{{ ansible_os_family }}.yml"
```

```rcl
facts as system

values:
    nginx_user: match system.os.family
        "debian": "www-data"
        "redhat": "nginx"
```

The converter reads the files in `vars/` for the families and distributions that
it knows, and a note names the others. On a system without a file the scenario
fails at the `values` block, as Ansible does at the task. A variable that a file
does not have keeps the value from before, and without one it is null on that
system. A variable with another type for each system is reported, and so is a
mapping that differs.

The variables win over the `vars` of the play, the role and the task, and
`set_fact` wins over them. Ansible evaluates them where they are used: a
variable that reads another one is reported where a task sets that one again.
A loop, `ignore_errors`, `dir`, `name` and a name with other variables are
reported. So is a file with a variable that a `set_fact` before it sets under a
condition. With a tag, a note says that `values` has no tags.

Where the version of the system or a condition decides, a variable becomes an
`if`. That is a name with `ansible_distribution_major_version`, the task
keyword `when`, and `first_found`, as a loop or as a lookup:

```yaml
- include_vars: "{{ item }}"
  with_first_found:
    - "{{ ansible_distribution }}-{{ ansible_distribution_major_version }}.yml"
    - "{{ ansible_os_family }}.yml"
```

```rcl
facts as system

fail "include_vars has no file for this system":
    when: system.os.family != "debian"

values:
    php: "8.2" if system.os.id == "debian" and (system.os.major ?? 0) == 12 else "8.3"
```

`skip: true` of the loop leaves out the step `fail`. The lookup has no value
where no file exists, so there the step stays. A variable without a value on
some systems can be null. See "Variables without a value".

Ansible also looks into the roles that call this one, before the directory of
the tasks. If a calling role has such a file and the role itself has none in
`vars/`, the task is reported. The same holds for the files of `copy` and
`template` and for the includes of a template.

The loop `with_first_found` looks for the file before Ansible evaluates `when`.
So Ansible fails on a system without a file, though `when` is false there. The
scenario goes on, and a note says so.

A step `fail` cannot stand for a task that has `ignore_errors` or `failed_when`,
or a loop that can be empty. Such a task is reported if some systems have no
file.

Ansible reads the minor version of Debian and CentOS, and `/etc/os-release` does
not have it, so a file such as `Debian-12.5.yml` is reported.

**Variables without a value.** A variable that a task sets under a condition, or
that only some systems have, can be null in the scenario. Ansible fails a task
that reads it, if the task runs. A step in front of the task does the same:

```rcl
param port: int? = null

fail "The variable port has no value":
    when: port is null

exec "serve $(port ?? 0)"
```

The value after `??` is never used. The variable is reported where the step could
fail and Ansible would not: with `ignore_errors`, in a condition with `or`, in an
expression with `if` or `default`, in `debug` with `var`, and in the body or the
condition of a loop whose list the input does not show. So are the tests `none`,
`number` and the other types of such a variable: Ansible 2.19 and later fail
there, and older versions give false.

**Handlers.** A handler runs once, at the end of its scope. `meta:
flush_handlers` runs the notified handlers before the next task, so the steps
since the first notification become a `group` that has the handlers itself:

```rcl
param settings: string

group "Run the handlers after these steps":
    handler restart_app:
        exec "systemctl restart app"

    steps:
        file "/etc/app.conf":
            content: settings
            notify: restart_app

exec "curl -fsS http://localhost:8080/health"
```

- A handler that a later step notifies too is declared twice. The one in the
  group gets a number, because it cannot hide the other.
- A group keeps its names: a result or a variable of these steps that a later
  task reads is reported there.
- As the last task, and where no task before it notifies a handler,
  `flush_handlers` is left out.
- A plain `import_tasks` with a literal path and an optional literal name can
  flush notifications from earlier tasks in the same list. The file and the
  tasks before it share a group up to the flush. A conditional import, a
  block or an include that needs to flush earlier tasks is reported. So is
  `flush_handlers` with a `when` of its own or with the tag `never`.
- The group runs its handlers in every run. Ansible leaves `flush_handlers` out
  in a run with `--tags` that does not select it. A note says so in a playbook
  with tags.

Ansible registers the handlers of a static role even if a condition skips
its tasks. A later `import_role`, entry in `roles`, or dependency in `meta`
can therefore change which handler runs for an earlier notification.
Runcil reports a conditional redeclaration when it cannot keep the earlier
call's handler behavior. The diagnostic also applies to static imports in
a task file or another role. A skipped `include_role` loads no handlers.

Ansible runs handlers in the order in which the playbook defines them, and so
does Runcil. A list in `notify` is written in this order. A handler of a scenario
runs once, so it stands behind each one that notifies it, and a note says so
where that changes the order: Ansible would run it twice. Handlers that notify
each other are reported.

`meta: end_host` and `end_play` are reported, because no step ends a scenario
with success: put the tasks after it into a group with the opposite condition.
Every other value except `noop` is reported too.

`unarchive` becomes `archive.extract` of `std/archive`, if the machine already
has the archive (`remote_src: true`). A URL as `src` and a file of the playbook
are reported.

- With `creates` below `dest` the operation does nothing if the path exists. It
  fails if the archive does not bring that path. For a path somewhere else, a
  step `fs.stat` looks for it first.
- Without `creates` both compare the files with the archive in each run.
- `--strip-components` in `extra_opts` becomes `strip`. Every other option of a
  program is reported, and so are `include`, `exclude` and `keep_newer`.
- The files belong to `owner` and `group`, or to the user of the step. Ansible
  as root keeps the owners that a tar archive names, and a note says so.
- The name of the archive decides about its format. Ansible tries one program
  after the other.
- `mode` holds for all files of the archive, which the operation does not do. A
  task with `mode` becomes an `exec` with `tar` and `chmod`, and needs a tar
  archive and `creates`.

A preview differs on a machine that does not have the archive yet. If a
`get_url` before the task would bring it, `--check` of Ansible shows the download
as changed and then fails, because the archive is not there. `--dry-run` goes on.
It shows the download, the extraction and the tasks behind it. It sends no
request and writes nothing. The extraction has `changed: unknown`, or `true` with
`creates` if that path is missing.

Neither value means that the archive will be there, because the operation could
not look into it. Without a step that brings the archive the preview shows the
same line, and the run fails at the extraction.

## Roles

A role becomes a directory with a module of the same name, and a play
imports it and invokes it. As the only input, `runcil convert roles/web -o
modules/web` writes the module to the top of the output directory; for a
playbook it stands in `roles/web/`. Another role with this name, from a
different directory, gets `roles/web_2/`, so their files stay apart.

A playbook at the root of a role can name it with
`role: "{{ playbook_dir }}"`. The converter reads the role from that
directory, including its defaults and handlers. It needs a main file of
tasks there. It never searches for a role with the same last path component.
The short form `roles: ["{{ playbook_dir }}"]` works too. Other computed
role names still need manual work. Quote names such as `"15"` and `"yes"`.
Ansible rejects numbers and Booleans even if a directory has that name.

The path that selects the role is fixed at conversion. If a step uses
`role_name`, `ansible_role_name` or `role_path` as text in this role,
Ansible gives it the absolute directory of the playbook. Pass that directory
with `--playbook-dir` when running the scenario. The export can then move
between checkouts. A variable that would replace the directory is reported.

When you name one playbook and one role, the converter reads the playbook
first in either input order. For example, `runcil convert site.yml roles/web
-o out` uses the module that the playbook exports for that role. This lets a
task notify a handler from a preceding role when both roles flush their
queues. Each invocation must have the right handler in scope. A directory
with the same name elsewhere cannot supply it. If the playbook does not
export that role, the converter processes the role on its own.

| Part of the role | Runcil |
|---|---|
| `tasks/main.yml` | the steps of the module `web.rcl` |
| `defaults/main.yml` or `defaults/main/` | `param` declarations with defaults. The comment above a line becomes the documentation of the parameter. A default that no file of the role reads is left out, with a note, and so is one that the role sets in `vars` too, because that value wins |
| `vars/main.yml` or `vars/main/` | a `values` block |
| `handlers/main.yml` | `handler` declarations of the module |
| `templates/`, `files/` | templates of the module, and files for `@embed` |
| `dependencies` of `meta/main.yml` | invocations of these roles before the first step |
| `description` of `meta/main.yml` | the summary of the module |

In `defaults/` and `vars/` the converter looks for `main.yml`, `main.yaml`,
`main.json` and `main` in that order. It reads only the first entry it finds.
For a directory it visits names in sorted order and descends into a
subdirectory without an extension when it reaches that name. It reads files
with the extensions above and files with no extension. It skips names that
start with `.` or end in `~`.

Each directory supplies one set of variables. A later file replaces the
whole value of a name, including a mapping. A value can refer to a name
from a later file. For example, `vars/main/10-name.yml` can set
`label: "{{ region }}-web"` and `vars/main/20-site.yml` can set
`region: west`. The role then sees `west-web`. Diagnostics and parameter
comments use the file and line of the definition that wins.

`roles:`, `import_role` and `include_role` with a literal name become an
invocation. The role is searched in `roles/` next to the playbook and next to
the playbook itself. A role in the `dependencies` of another one is searched
next to this one in between. In a playbook, `include_role` and `import_role`
do not add the calling role's parent directory to the search. If
`more/wrapper` calls `leaf` and the only copy is `more/leaf`, give
`--role-dir more`. Without it the call is reported. A dependency on `leaf`
in `more/wrapper/meta/main.yml` can still find `more/leaf`.
A directory `roles/` inside a role is not searched. The converter reports a
missing role, such as a role from Ansible Galaxy. If a file occupies the
requested name at an earlier location, the search stops with a report.
For example, a file `roles/web` beside the playbook prevents a call to a
later role `web`. Rename the file or choose an unambiguous role name.

If the project keeps its playbooks in a subdirectory, specify the root to
bound the files Runcil can read. To use `roles/` under that root, give
`--role-dir roles`. Neither the project root nor the working directory
adds a location to the playbook's search. A playbook at the top level
still finds its own `roles/`. A missing role prompts a suggestion to add
`--role-dir roles` only if that directory was outside the search. For
example, `roles/site.yml` already searches `roles/` as the directory of
the playbook. Runcil reads no `ansible.cfg` or Ansible environment settings.

```sh
runcil check --project-root . --role-dir roles --os linux playbooks/site.yml
runcil convert --project-root . --role-dir roles playbooks/site.yml -o converted
```

Projects can keep several directories of roles. Give one `--role-dir` per
directory, in order. Relative directories start at the project root.
Absolute directories must be under the same root. Without `--project-root`,
`convert` uses the project of the first input when given this option.
The directories must already exist. Parent components, symbolic links
below the root and the `.runcil` store are outside this search. The tool
validates every directory before conversion.

```sh
runcil check --project-root . --role-dir services --role-dir shared playbooks/site.yml
runcil run --project-root . --role-dir services --role-dir shared playbooks/site.yml --dry-run
runcil convert --project-root . --role-dir services --role-dir shared playbooks/site.yml -o out
```

These commands look for `web` in `playbooks/roles/web`, then `services/web`,
then `shared/web`, and finally in `playbooks/web`. A dependency of a role is
searched beside this role before the last place. Dependencies and nested
calls keep the search of the playbook. The first matching directory wins,
even if the role has an error.
To include the project's top-level `roles/`, give `--role-dir roles` at
the desired position. The exported files need no search option.

A playbook can name a role by its collection, such as `fresh.site.paint`. If
the collection is in the project, give its directory with `--collection`. For
a project that is a collection itself, this is `--collection .`:

```sh
runcil check --project-root . --collection . playbooks/site.yml
runcil convert --project-root . --collection . --collection vendor/base playbooks/site.yml -o out
```

The file `galaxy.yml` in the directory says the namespace and the name. The
role is then `roles/paint` of this directory. A short name is looked up in the
collection of the calling role first, then in the one that holds the playbook,
and then in `roles/` beside the playbook, as in Ansible. These cases are
reported, because Ansible searches in another way there: a role whose metadata
names another given collection in `collections`, a role of a collection that a
playbook outside of it finds by a relative path or by `--role-dir`, and an
import of a playbook that is not in the same collection. A role whose
directory has a dot in its name, such as `roles/author.nginx`, belongs to no
collection, because a dot separates directories in the name of a role there. A name with a hyphen is
no full name there, and Ansible does not find such a role either. A module of
the collection is not converted. If it has the short name of another module,
such as `stat`, or if `meta/runtime.yml` sends this name elsewhere, a task with
the name is reported.

The tool looks for no other collection, reads no `ansible.cfg` and downloads
nothing. A project without the option converts as before.

A literal path that starts with `../` uses the same directories
in order. For example, `../roles/web` from `playbooks/site.yml` can select
`playbooks/roles/web` first and then `roles/web` in the project. Give
`--project-root` for conversion. Write all parent components first. The
directory `roles/` can be a link to another one of the project. Any other
symbolic link in a role path of this form stops the search, and so does a role
outside of the project.

Input and output paths on the command line start at the working directory.
Roles, imports, and input files must stay inside the selected project,
including the targets of symbolic links. The output may be outside it.

**Parameters.** If the play sets no variable of the role, its scenario takes
all parameters of the module over with `embed web.Params` and `forward args`.
Else it gives the module the variables that it has, and a note lists the
defaults that stay inside. A variable that the role reads and does not define
gets its type from the play; if nothing defines it, it becomes a parameter of
the module and of the scenario.

The default of a parameter reads only other parameters. A default that reads a
fact becomes a parameter that can be null and a value with the default behind
it, such as `url_2: url ?? "$base/$(system.os.id)"`, and so does a default that
reads such a value. A default that reads a value of `vars/main.yml` is reported,
and so is one that reads a variable which a task sets again. A default that
reads a secret becomes a value of the module, with a note.

An empty list or mapping as the default does not say what it holds. The loops
over it do, and for a mapping `combine` with others (see
[Mappings](#mappings)):
`item.name` gives its elements a field `name`, and `item.state |
default('present')` an optional field `state`. The converter declares a type
with these fields. A field that nothing gives a type is a string. A default with
elements shows its fields itself, and gets the optional ones that the role reads
and the default does not have. A key that a mapping does not have is no value:
`is defined` is `false` and `default(d)` is `d`.

**Several callers.** A role or a file of tasks becomes one module for all
places that run it. A place gets a module of its own, such as `web_2.rcl`,
where the first one would read something else there than Ansible does:

- the role reads a variable with `default(...)` or `is defined`, and only one of
  the places has the variable. This can also be two plays, or two calls in one
  play. A default that another role gives to one of them counts too;
- a place gives a variable with the name of a fact, such as
  `ansible_os_family`, or a default of a role inside the role;
- a place gives a variable another type, such as a list and not a text, or `5`
  and not `"5"` where a condition of the role compares the variable with such a
  text;
- a name in the role means another role for a playbook in another directory.

A role or a file gets at most 64 modules. A call that needs one more is
reported.

**A text default and a value of another type.** The default of a role gives its
parameter the type. With `domain: ""` in the role, a caller that writes
`domain: false` gives it the text `False`. That is enough to print it. In a
condition it is not: `false` and `0` are not true in Ansible, and their texts
are. So the converter reports such a call if the role tests the value, as in
`if domain`, `default('none', true)` or `domain is false`, or compares it with a
text that can also be a number or a Boolean, as in `port == '80'`. Give a text,
such as `domain: ""`, or write a default of the same type in the role. A value
that is true in both, such as `port: 8080` under `if port`, needs no change. It
can also come from the default of an outer role, if no call gives that role 0.

An inventory has to give a text too. A run over hosts accepts no number or
Boolean for a text, so the converter reports it. It looks at the value that each
host of the play has in the end, from its groups and files. For a single host
with `ansible_connection: local` a number can stand for a text that no condition
tests. If the default is a text, a number or a Boolean, an empty value, a list
and a value of another type are reported as well. The run would stop, or print
another number.

**A module keeps its names.** These uses are reported where they stand,
because Ansible shares the names of a role with the whole play:

- a task reads a variable that a role set, with `register`, `set_fact` or its
  `vars/main.yml`, unless the module can publish it, as described below;
- a role reads the result of a task of the play;
- a task of the play reads the default of a role, and the play does not define
  the variable. After the role, a default that the scenario took over is a
  parameter like any other;
- a variable is given to a role that also sets it, unless the role sets it only
  where it is not defined;
- a parameter of a role, or a variable of `include_role` or `include_tasks`, has
  another value in the `vars` of a task, a block or an import inside, or from
  `include_vars`. In Ansible the given value wins there. So does a variable of
  `include_role` or `include_tasks` over a parameter of a dependency inside;
- the `vars` of a block or an import give a variable another value than
  `vars/main.yml` of a role inside. In Ansible the value from outside wins;
- `include_vars` sets a variable, and a later role gives it another value in the
  `vars` of a task. In Ansible the file wins;
- a play reads a default or a variable of `vars/main.yml` that it gets from a
  role inside another role, also if the outer one stands in `include_role`, or a
  default of a role with `public: true` that runs only under a condition or that
  another such role has too. A role with its own default of this name, and a
  call that gives the variable, are converted;
- the value of a variable for a role reads another one, which has a new value
  in the role: from `set_fact`, `register` or `include_vars`, from the vars of
  the role, or in the `vars` of a task that reads the first one. Ansible
  evaluates the value again for every task, and the module gets it once;
- the condition of a role, an import or a block reads a variable that has a new
  value inside, also as the name of a loop. Ansible asks the condition again for
  every task;
- a role and the play, or two roles, have different handlers with one name:
  Ansible runs only the last one;
- a task notifies a topic or a name, and a handler of another role or of the
  play has it too. Ansible runs all of these handlers, and a module knows its
  own. For a shared topic, keep a single queue in the scope of the play.

**A module publishes what a later file reads.** If a role or a file of tasks
sets a variable and something behind it reads the variable, the module gets an
entry in `outputs`, and the caller reads it from the result of the call. A
module that comes later gets it as an argument. Names that nothing outside
reads stay in the module. This holds for:

- a value of `set_fact` that is a text, a number, a Boolean or a list of these,
  and that the module sets in every run;
- the field `changed` of a registered result, also as `is changed`. The output
  of a program stays in the module;
- a value from a role that the module itself runs.

The call must run once in every run, so it has no `when`, `loop` or tags, and
no task of the module has tags. A value under `no_log`, a value computed from
one, and a value from a secret stay in the module. Everything else is reported
as above.

A module gets a value when it is called, and Ansible looks a variable up when a
task reads it. So these places are reported:

- A task sets a variable, and a later role gives it another value in
  `vars/main.yml`, with `include_vars`, or in the `vars` of a task, a block, an
  import or a dependency. In Ansible the value of the task wins there. The
  `vars` of `include_role` and `include_tasks` and the parameters of a role win
  over the task, as they do in the scenario.
- A role gets a variable as a parameter, from the `vars` of its include or as
  the name of a loop, and a role inside it sets this variable. The same holds
  for the `vars` of `include_tasks`.
- A handler of a role reads a variable, directly or through another one, that a
  later task or role sets before the handler runs. A second call of the same
  role only gets a note.
- A role or a file of tasks in a loop reads a variable before it sets it. In
  Ansible the next item gets the value of the last one, and here each item gets
  that of the caller. The same holds for a task in a loop that reads the result
  that it registers, other than in `until`, `changed_when` and `failed_when`.
- The value of a variable for a role, or the default of another role, reads a
  variable that has another value in the called role: from its defaults, its
  `vars`, a task there or the call itself. Ansible evaluates the value there. The
  same holds for `role_name`. Two cases are not found: a file of tasks stands
  between the two roles, or the value of the play has `default(...)` for a
  variable for which a role further inside has a default.
- A role runs a second time as a dependency, or for each item of a loop over
  `include_role`. Ansible leaves this out. It is reported if the role sets a
  variable that another file has set in between, or if something reads a result
  or a computed value of it. Otherwise it gets a note.

Two adjacent, plain entries in `roles` can share a named action when each
role flushes its handlers and leaves none pending. The second role can
notify a unique `command` with literal text, or a `service` restart or reload
with a literal service name, from the first role. The converter puts this
action before the second role's own handlers. It runs once per flush that
has a change, even if several tasks notify it. A `listen` topic, variables
in the action, extra handler keywords or a different execution context need
a manual step. A standalone role cannot use another role's handler without
the play that declares both.

Without a flush, several plain roles can notify one literal action. The
converter places their tasks in the play and keeps each role's template
and file paths separate. A change to a notifying task queues the action
once, even if a task in another role also notifies it. A change to an
unrelated task cannot queue it. The action waits until the end of the play's
tasks and does not run after a task fails.

This form requires distinct roles without parameters, defaults, variables,
metadata or nested imports, one handler and no other listeners. The tasks
can use `copy`, `template`, `debug` and `fail`, with optional `name`, `when`,
`notify` and `no_log`. The same limits on the handler action apply as above.

**`become`.** A role that runs with `become` is invoked through the session,
`sudo.web`, and its steps are plain. A task with a `become_user` of its own gets
its session inside the module. Three forms are reported: `become: false` on a
task of a role that runs with `become`; another `become_user` on a task of a
role that runs as a user other than root, because the module cannot go back to
the user of the connection; and a role that runs at two places where its tasks
need different sessions. For a role as the only input, no play says whether
`become` is set: a task with `become_user` alone runs as that user, and a note
says so.

**Order.** Ansible runs the handlers of all roles after the tasks of the play.
The invocation of a role that notifies a handler has `deferHandlers: true`: the
scenario runs its handlers at its own end, with the variables of the role. So
has a block that is a `group` with such a role inside. The handlers of a role
whose last task is `flush_handlers` run at its end, as in Ansible.

Handlers of roles in `roles:` run first, then handlers of the play, then
those of roles that tasks include. The converter keeps this order when
consecutive tasks notify the play handlers before the included roles.
It puts those tasks and their handlers in a group with `deferHandlers: true`.
They still run after the tasks of the section, before `post_tasks`.

These differences stay:

- `flush_handlers` inside a role also runs the handlers that wait before the
  role. A module does not see them, so the steps that notified them become a
  `group`, and they run just before that role. A note says so. Where these steps
  stand outside the block of the role, or the role reads a name that the group
  would keep, they run at the end of their own scope.
- `flush_handlers` as the last task of a role, in a block with a condition: the
  handlers run after the tasks of the play, also where the condition is true. A
  note says so.
- When that group would hide a registered result or a later binding, the
  handlers of the role that `include_role` or `import_role` names run first.
  The same applies if the play notifications are in a block, spread across
  separate tasks with other steps between them, or follow the included role.
  A note describes the difference where both kinds of handler are notified.
- The handlers of a role in `rescue` or `always` run at the end of that part. A
  note says so.
- A role that runs more than once, in several calls or in a loop, runs its
  handlers for each call that notifies them. Ansible runs them once, with the
  variables of the last call. A note says so. There is none for two different
  roles whose handlers have the same name and the same content: Ansible runs one
  of them, and the scenario both.

Ansible normally runs a role once in a play for the same name and variables.
The converter leaves the second entry out. Two names such as `web` and
`./web` can point to the same directory. Each runs with its own name, even
when the first call is a dependency of another role. The converter cannot
leave out a repeated dependency inside two other modules and writes a note.

Inside a role, `role_name` and `ansible_role_name` come from the call. A path
such as `../roles/web` keeps that spelling. Only an explicit `--collection`
adds a collection prefix to `ansible_role_name`. Neither `galaxy.yml` nor
an `ansible_collections/` directory alone adds one. A directory such as
`author.nginx` is an ordinary role even in a declared collection. It keeps
that name for both variables. A task loop variable or a template local can
shadow either name within its own scope. The name of the role is visible
again outside that scope. The converter reports a role argument that tries
to replace either name. Use another variable for an input. These rules do
not allow paths in [sources with a computed name](#sources-with-a-computed-name).

A literal `tasks_from` on `import_role` or `include_role` selects a file under
the role's `tasks/` directory. For example, `tasks_from: setup/network` tries
`tasks/setup/network` first, then the same path with `.yml`, `.yaml`, or
`.json`, in that order. The selected file runs with the defaults, variables,
dependencies, handlers and file search paths of its role. Different entries
of a role can be called in the same play. A missing file, a computed selector,
a path with a link, an empty component, `.` or `..`, and a cycle are reported.
A named entry with role argument validation or an explicit `public`,
`allow_duplicates` or `rolespec_validate` option is also reported.

`ignore_errors` and `environment` on a role are reported, and so are
`apply` with anything but the tags of the include, a role with a computed
name, and a directory at `tasks/main/`, `handlers/main/` or `meta/main/`.
The plugins and the modules of a role are Python and are not
read.

## Files of tasks

A file that `include_tasks` or `import_tasks` names becomes a module next to the
scenario or the module of the role, and the task becomes its invocation. `loop`
of an include becomes `each`. The tasks stand in the scenario itself where a
module cannot do the same: a task notifies a handler, sets a variable that
another file reads, reads the result of a step of the scenario, needs another
session than the module has (`become: false` under `become`, or another
`become_user`), or has `flush_handlers`, or the import has `environment` or
`ignore_errors`. The same holds for a task with the tag `never` in an import
with tags, and for a task with a tag in an import with `never`. An include with
`loop` is reported then.

A role can have a file of tasks in a subdirectory of `tasks/`, or use one
outside of the role. Such a file finds other files in an order of its own. An
include looks in the role first, then in `tasks/` beside the playbook, beside
the playbook, and last beside the file. An import looks in `tasks/` of the
directory in which Ansible is started, then beside the file. For a file of
handlers it is `handlers/` there. Where the converter would take another file
than Ansible can, the task is reported.

For `include_tasks`, `include_role`, `import_tasks` and `import_role`, the short
name and the `ansible.builtin.` and `ansible.legacy.` names follow the same
rules for tags, conditions and the scope of the tasks. A module in another
collection with the same last name does not count as an include or import.

Ansible evaluates the condition of `include_tasks` and `include_role` once, so a
task of the file can set a variable that the condition reads. The condition of
`import_tasks` stands on every task, and such a task is reported. The old
`include` with a literal file and without a loop is read as `import_tasks`, and
a note says so.

An include whose file the system chooses, such as
`setup-{{ ansible_os_family }}.yml` or a list with `first_found`, becomes one
step with a condition for each file that exists. On a system without a file the
step `fail` ends the run. Any other computed name is reported. On `include_tasks`
and `include_role`, `become`, `environment` and `ignore_errors` are reported,
because Ansible does not give them to the tasks of the file.

Each `import_playbook` can supply a `vars` mapping of literal strings,
integers and booleans. The values belong to every play reached through
that import. An outer import takes precedence over an inner one. Both
override the play's own `vars`, and `vars_files` takes precedence over all
three. A later sibling starts with its own variables.

```yaml
- import_playbook: deploy.yml
  vars: {tier: staging, port: 8080}
- import_playbook: deploy.yml
  vars: {tier: live, port: 8081}
```

Here, if `deploy.yml` has one play, `convert` writes `deploy.rcl` and
`deploy_2.rcl`. Run them in that order. Running the original entry
playbook executes both plays in order. With several plays, each imported
copy gets a separate set of numbered files. Plays with an empty or null
`vars` field inherit the import values as usual. If `deploy.yml` is also
an explicit input, it keeps `deploy.rcl` regardless of argument order.
Imports with variables use the next available suffix.

The converter reports computed names and values, encrypted values,
special Ansible variables, the variable `tags`, and directives such as
`when`, `tags` and `vars_files` on an import. It also reports files of `group_vars/`
and `host_vars/` next to a playbook of another directory. A play that
reads a variable which a task of an earlier play sets is reported too.
Ansible keeps such a variable for the entire run. Each generated scenario
has its own variables.

## Sources with a computed name

A template and `@embed` have a fixed path. Two prefixes in `src` for `copy`
and `template` can select that file at conversion time.

- `"{{ role_name }}/service.j2"` searches the usual role and task directories
  with the role's short name. A role called by a path such as `../roles/web`
  needs a literal source instead. Ansible can give the entire path as its
  name.
- `"{{ playbook_dir }}/settings.ini"` selects the file directly beside the
  playbook that contains the play, including a playbook imported by another.
  A file in the role's `files/` or `templates/` does not override this choice.
  With `--project-root`, a parent component may lead to another directory
  inside that project. Without a larger root, the playbook directory is the
  boundary. A role that uses this prefix needs its calling playbook.

In both forms the rest of the path is fixed. The converter reads a regular
file, rejects symbolic links in that path and keeps the selected contents
in the result. It reports nested template file lookups in these forms.
Reusing a role in two different playbook directories can produce separate
modules. An ordinary value such as a command argument that reads
`playbook_dir` still takes its directory from the caller at run time.

For other computed names, the converter can write a step for each file
that the input has for it.

- A loop over literal items, as in `src: "{{ item }}.j2"`, becomes a step for
  each item. The short form works too. For example, with
  `with_items: [blue, green]`, the task
  `template: src={{item}}.j2 dest=/etc/{{item}} mode=0640` reads both
  `blue.j2` and `green.j2` at conversion time. The converter splits the
  options before substituting the item. A space in a file name stays
  in the name, and `mode=644` means the string `"644"`. A source chosen
  only at run time still needs a rewrite.
  With `register`, the result is changed if any file changed and
  skipped if every item was skipped. For example, a later task can use
  `when: files.changed` to reload a service once. Per-item results, a loop
  that reads its own result, and registered file loops that ignore errors
  or set their own failure or change tests still need a rewrite.
- A loop can pair a fixed source file with a destination that depends on
  the target. For example, `src: "{{ item.src }}"` and `dest: "{{ item.dest }}"`
  can read `{src: blue, dest: "{{ dirs.data }}/first"}`. Only `blue` is
  selected on the controller. Each destination is evaluated when its step
  runs. The two fields must be distinct, the task must use each as a whole
  and only in that option, and the destination cannot refer to the loop
  variable. The other fields in the list must be literal.
- A name with a fact of the system, as in `{{ ansible_os_family }}.conf.j2`,
  becomes a step with a condition for each file, as for an include.
- A name that one variable gives, such as the default of a role, becomes a step
  for each value that the input has for the variable. Before it a step `fail`
  ends the run if the variable has another value: the scenario does not have
  that file.

When the value is known, `src: "site-{{ choice | default('other', true) }}.conf"`
selects `site-other.conf` for an empty string, `false` or zero. The string
`"False"` selects `site-False.conf`. Without the second argument an empty
string selects `site-.conf`. The filter also accepts the name `d` and the
named arguments `default_value` and `boolean`. The flag must be a literal
boolean. An unknown source still needs a rewrite.

When a file name depends on a string parameter of a role, each caller
must supply a string or use the string default. The converter reports
other types before choosing a file. For example, if the default is
`"False"` and a caller passes `false`, converting that argument to text
would select the wrong file. This check also applies to nested roles.
A caller can compute a string, for example `"{{ name }}-copy"`. When
another call computes a different name, its module needs the files that
the new expression can select.

Filters apply in order. With `choice: "dir/"`, `choice | basename | default('other', true)`
selects `other` because the last path component is empty. `basename` needs
a string and takes no arguments. The converter reports unsupported or
duplicate arguments even if a file with the resulting name exists.

## Expressions

The converter reads the expressions of Jinja2 in strings, in conditions and
in templates, and writes them as expressions of Runcil. It does not execute
Jinja2 or read values from a running play.

The converter checks constant arithmetic in the Runcil expression it writes.
For example, `2 * -9223372036854775807` exceeds the signed 64-bit range of
`int`. The report names the task and the scenario stops there with `fail`.
The same applies to a constant division by zero, a nonfinite result and an
explicit conversion to `float` that would lose precision. Keep the order of
operations in mind. In `(9223372036854775807 + 1) - 1` the sum is already
too large. If the result depends on a parameter, as in `amount * 2`, the
program checks the arithmetic when it runs.

| Jinja2 | Runcil |
|---|---|
| a name, `a.b`, `a['b']`, `a[0]`, a literal, a list, a mapping | the same |
| `==`, `!=`, `<`, `<=`, `>`, `>=`, `not`, `+`, `-`, `*` | the same; `0 < a < 5` becomes `0 < a and a < 5`, and `+` of two lists `concat` |
| `a / b` | `convert[float](a) / convert[float](b)`, as Python divides; `(a / b) \| int` becomes `a / b`. For numbers above 2^53 the result is exact, and Python rounds it |
| `a ~ b`, `"text {{ a }}"` | `"$a$b"`, `"text $a"` |
| `a and b`, `a or b` in a condition, or between Booleans | the same |
| `a or b` as a value | `a if a != "" else b`: Jinja2 gives the first operand that counts as true, and else the last one. `c and a or b` is `a if c else b` |
| `a and b` as a value | `b if a != "" else ""`. Operands of different types are reported, for `or` too |
| `a in b` | `a in b` for a list, `contains(b, a)` for a text |
| `x if c else y` | the same |
| `x is defined`, `x is undefined` | `x has value`, `x is null` for a variable; `is present`, `is missing` for a field |
| `x is none` | `x is null` |
| `x is true`, `x is false`, also `x is sameas true` and `x is sameas false` | `x`, `not x` for a Boolean. Both tests give `false` for a text or number, including `"false"`, `0` and `1`. The forms with `is not` negate that result. |
| `packages[ansible_os_family] \| default(d)` | `packages.Debian if system.os.family == "debian" else d`, with a condition for each key that names a system. The facts are those of the names of files, also joined, as in `ansible_os_family ~ '-' ~ ansible_distribution_major_version`. A key that is not a string, such as `7`, is left out with a note, because Ansible does not find it. Without a default the value is reported, and so is an index of other variables |
| `x is match(p)`, `x is search(p)`, `x is regex(p)` | `regex.matches(x, p)`, with `^` in front of the pattern for `match` and `(?i)` for `ignorecase=true`. `search` and `regex` accept `multiline=true` for anchors at line boundaries. `match` still needs the start of the entire text. `\w` and `\b` know only the letters of ASCII, and a note says so |
| `x is number`, `x is string` and the other types, in a condition | `true` where `x` has this type. A note says that the scenario takes no other value |
| `x is version('1.2', '>=')` | `version.ge(x, "1.2")`, and `major >= 8` for a number. `1.2` and `1.2.0` are one version here, and in Ansible the longer one is later: a note says so where this can matter. A version with letters ends the run; reduce it with `regex_search` first. `strict` and `version_type` are reported |
| `r is changed`, `r is failed`, `r is skipped` | `r.changed == true`, `r.failed`, `r.skipped` |
| `r is succeeded` | `r.succeeded`; `not r.failed` for a step that can be skipped, because Ansible counts a skipped task as succeeded |
| `r is failed` in a template | A parameter `r_failed: bool` of the template, which gets `r.failed` |
| `r is failed` after a loop with `ignore_errors` | `len([i for i in r.iterations when i.failed]) > 0`: Ansible calls the loop failed if an item failed |
| `r is skipped` after a loop | `r.skipped or len(r.iterations) == 0`: Ansible skips a loop without items |
| `r is changed` after a command with `ignore_errors` | `r.exitCode has value`: for Ansible a command that failed has changed something. With a condition in `changed_when` it is reported |

| Filter | Runcil |
|---|---|
| `default(d)` | the default of the parameter, else `x ?? d`. `default(d, true)` becomes `x if x != "" else d` |
| `default(omit)` | the option gets a value that can be missing, such as `item.mode`, or `args.mode` for a parameter. A text for `groups` is split at its commas |
| `lower`, `upper`, `trim`, `replace`, `join`, `split`, `length` | `lower`, `upper`, `trim`, `replace`, `join`, `split`, `len`. `split` needs its separator. `lower` and `upper` change only the letters of ASCII: a note says so, and a text of the playbook with another letter that Ansible would change is reported |
| `list` | The list itself, or the keys of a mapping as for `x.keys() \| list`. A text is reported |
| `x.keys() \| list` | A list of string keys in input order for a fixed mapping. Repeating a key keeps its first position. For a map supplied at run time, `keys(x)` returns the keys in sorted order and the converter writes a note. Non-string keys and records with varying keys or order are reported |
| `first`, `last` | `x[0]` and `x[len(x) - 1]`, which fail for an empty list as in Ansible. `last \| default(d)` becomes `last(x) ?? d`. After `split` it is `last(...) ?? ""`, because that list has an element |
| `int` | `parse[int](x)`. It fails for a text that is no number, where Jinja2 gives 0, for `24.04`, where it gives 24, and for a number between spaces |
| `string` | an insertion |
| `bool` | the Boolean itself, or `lower(x) in ["yes", "on", "1", "true"]` |
| `to_json`, `to_yaml` | `json`, `yaml`. The text has other spaces than that of Python |
| `to_nice_json` | `json(value, indent: 4)`, or the literal `indent`. A mapping keeps the order of its keys, and Ansible sorts them |
| `to_nice_yaml` | `yaml`. The layout differs, and a note says so. The options for the layout, such as `width`, have no effect |
| `urlencode` | `escape.url` followed by `replace` to keep `/` in a text. A mapping or list of pairs forms a query in Jinja and is reported here |
| `quote` | `quote.sh`, which puts every text between quotes. In `command` and `shell` the insertion alone: it is one word already. Between other quotes, such as `"{{ x \| quote }}"`, it is reported: a shell reads its quotes as a part of the text there |
| `from_json`, `from_yaml` | `json.decode`, `yaml.decode`. A field can be compared with a value or used as a condition. A task condition must return a Boolean. A missing field without a default fails. `default(true)` replaces a missing field and keeps `false` and `null`. `not` tests a value for truth, including empty lists and maps. Using a protected field directly as a condition is reported. |
| `b64encode`, `b64decode` | `base64.encode`, `base64.decode` |
| `x.splitlines()` | `lines` after mapping Python line breaks to line feeds. CRLF counts as one break. A final break adds no empty line. Arguments are reported. |
| `split`, `x.split(...)`, `x.strip()`, `x.lower()`, `x.upper()`, `x.replace(a, b)`, `x.startswith(a)`, `x.endswith(a)` | `split`, or `regex.split` without a separator; `trim`, `lower`, `upper`, `replace`, `startsWith`, `endsWith`. Other methods of Python are reported |
| `x[2] \| default(d)` | `at(x, 2) ?? d` for a list |
| `ternary(a, b)` | `a if x else b` |
| `x \| type_debug` | The Ansible type name for a scalar literal or a variable with a plain YAML value. For example, `"007"` gives `str`, `true` gives `bool`, a list gives `list` and a mapping gives `dict` |
| `map('trim')`, `map(attribute='name')`, `map(attribute='uid', default=0)` | `[trim(x) for x in list]`, `[x.name for x in list]`, `[x.uid ?? 0 for x in list]`, for each filter that is converted alone |
| `select`, `reject`, `selectattr`, `rejectattr` | `[x for x in list when x.admin]`, for each test that is converted alone and for `equalto`, `in`, `>` and the other comparisons |
| `flatten`, `flatten(levels=1)` | `flatten` once per level. In a list of strings, the conversion skips the exact texts `null` and `None` at the levels visited. A limit of zero or less keeps inner lists intact |
| `union`, `intersect`, `difference` | `unique` of `concat`, or of a list expression. Ansible gives the elements in any order, and a note says so |
| `combine` | `merge(a, b)`, for mappings that are read only as a whole. A computed key becomes an insertion: `{"$zone": value}` |
| `dict2items` | A list of `{key: ..., value: ...}`, for a mapping whose values have one type: in the order of the input where the input gives the keys, and else in the order of the keys |
| `item.name \| default(item)` | `item.name`: an element is a mapping, and a note says that a text is not accepted. For a list of texts it is `item` |
| `path_join` | A nonempty list or tuple of strings written in the expression. On POSIX, an absolute component starts a new path. Repeated slashes and dots stay in place. A final empty component can add a trailing slash. |
| `basename`, `dirname` | `regex.replace` with a pattern |
| `splitext` | For a POSIX path, `first` gives the root and `last` gives the final extension, including the dot. The indexes 0 and 1, or -2 and -1, select the same parts. Use `list` for both. Dots in a directory or at the start of the final name stay in the root. |
| `range(n)`, `range(start, stop)`, `range(start, stop, step)` | Literal integers with a nonzero step. The end is excluded. With `list`, the result becomes at most 1,024 integers in order. A larger list needs a different input. With `in` or `not in`, a step of 1 or -1 gives two bounds without building a list. A bare range, named arguments and computed bounds are reported. |
| `unique`, `sort` | `unique`, `sort`. `sort` puts capital letters first, where Jinja2 ignores the case; a note says so |
| `comment` | The text with the signs of a comment, for a text that the input gives, such as `ansible_managed`. The styles and the arguments of Ansible, except `newline` and the counts |
| `"%04d" \| format(n)` | A literal format with one integer and one field, `%d` or `%01d` through `%020d`. A pair `%%` prints one percent sign. The minimum width includes the minus sign. Extra digits stay intact. |
| `indent` | `regex.replace` that puts the spaces in front of every line but the first one, with literal arguments |
| `regex_replace`, `regex_search` | `regex.replace`; `regex.find`, or `regex.matches` in a condition. A numbered capture with a fallback, such as `((x \| regex_search('id=(\d+)', '\1')) or ['unknown'])[0]`, reads the captured text or the literal fallback. Patterns that can skip a group are reported. Without a fallback or a match `regex_search` gives an empty text, and in Ansible `None`; a note says so. A pattern outside of the subset of RE2 that Runcil has is reported. `$` is the end of the text; in Python it is also the place in front of a line break at the end, and a note says so |

A replacement in `regex_replace` may be a string expression. For example,
`text | regex_replace('old', 'node-' + name)` inserts the value of
`name` as data. A dollar sign in that value stays a dollar sign, even in
`$1`. A backslash in a computed replacement fails before the step runs,
even if the pattern finds nothing. Use a literal for Python escapes and
group references. The pattern still has to be fixed.

In a mapping expression a repeated string key keeps its first position
and takes its last value. The converter reports the repetition if any
key is computed or if replacing a value would drop an expression that
can fail. This rule applies to expressions inside `{{ ... }}`. A duplicate
key in YAML is still an error.

For `type_debug`, the converter uses the value in the current scope.
A role default sets the type of its parameter. A note explains that the
caller must supply that type. The converter checks each call, even if a
type assertion was the only task in the role. A number cannot stand in
for a string when the role inspects its type.

A variable with only an inferred type, a template, a secret or a result
from a task still needs manual review. This includes a value forwarded
through another role if the converter cannot establish its YAML type.
The converter also reports expressions such as `hosts[0]`. Replacing
that access with a type name could hide a failure on an empty list.
The parser represents a list and a tuple in Jinja the same way, so the
converter reports both when written directly in an expression.

Every other filter, test and function is reported, except for the tests in an
assertion that name a type. So are lookups,
methods of Python, `if` without `else` outside of a text, `//`, `%` and `**`, a comparison of a
number with a text, and a list or a mapping in a text.

**Conditions.** A text is true if it is not empty and a list if it has an
element, as in Jinja2: `when: name` becomes `when: name != ""`. ansible-core
2.19 accepts only a Boolean there.

**Older variable lists.** Before ansible-core 2.18, a play, task or block
could give `vars` as a list of mappings. This includes an `include_role`
call. The converter reads the list in order and reports the version
boundary. An empty list adds no variables. A later value of the same name
replaces the earlier value in this scope. A reference can use a variable
defined farther down the list.

```yaml
- include_role: {name: sample}
  vars:
    - color: red
    - color: "{{ shade }}"
    - shade: green
```

The role sees `green`. A later task outside the call keeps its own view
of `color`. The converter checks every mapping and key, even if a later
entry replaces a value. It reports a repeated mapping value because the
controller's `hash_behaviour` can change the result. It also reports
lists on `roles` and `import_role`. In tests with core 2.13.2 the next
task saw the role's variable. With 2.17.14 it saw the outer value. Check
the intended scope before rewriting such a call.

The [comparison](../tests/compared/legacy-vars/check.sh) checks six files
from the original and the exported scenario. Run the same fixture with
`sh tests/compared/legacy-vars/check.sh --reference` in the environment
of either historical controller. Use only a disposable test environment.

**Variables.** A variable that nothing in the playbook defines becomes a
parameter. Its default is that of the filter `default`, if every use gives
the same one. With several defaults, or with a test for `defined`, the
parameter can be null. Its type is that of the default, else the one that a
use needs, such as `int` for a comparison with a number, else `string`. An
empty list of the playbook becomes a parameter with the default `[]`, because
the list does not say what its elements are: they are strings, unless a use
needs another type. A list of mappings with different keys gets a `type` with
optional fields.

A variable that only conditions read is a `bool`, and one that also stands in a
text or a list is a `string`. A variable whose fields are read, such as
`app.port`, gets a `type` with these fields.

### Mappings

For `platforms[ansible_architecture] | default(ansible_architecture)`,
the converter looks up `system.machine` in a `map[string]` built from
the fields of `platforms`. The same lookup works with `ansible_machine`,
`ansible_facts.architecture` and `ansible_facts.machine`, including
quoted dictionary keys. A named mapping must have fixed string keys and
string values. A variable that shadows the fact is reported.

The keys match exactly. With `{aarch64: arm64, amd: amd64}` the result
for `aarch64` is `arm64` and the result for `x86_64` stays `x86_64`.
Give a default for a missing key. An empty value keeps its empty string
unless the second argument of `default` is true. Other reads of the
record keep their original field names and key order.

A mapping usually becomes a record, whose keys are fixed. Some configuration
keys, such as `service.cache.size` and `daily-option`, cannot name record
fields. If those keys are literal strings and the values have one scalar
type, a loop uses a map for lookups and a separate list of keys. For
example, `{service.high: 17, service.low: 0}` becomes a `map[int]`.
`keys() | list` can also read keys whose values have different types.
`dict2items` and `with_dict` can read records such as
`{web.example: {port: 80}, api-host: {port: 81}}` through `item.value.port`.
In play, role and task variables, `.items()` and `dict2items` keep the
input order. `dictsort` ignores case and keeps the input order for ties.

A role default that a loop reads with `.items()`, `dictsort` or `dict2items` becomes a
`map`, so that the run or the caller can give other keys:
`param options: map[string] = {Port: "22"}`. The values of a map have one type.
For `dict2items` and `with_dict` the values can be records. For example, when a
loop reads `item.value.region` and `item.value.color`, an empty default `apps: {}`
becomes a map whose values have those two fields. A caller can supply new
application names. The empty map runs no steps.

Where the default has texts, numbers and Booleans, they become the texts that
Ansible writes. A list or a mapping without a value, such as `options:`, becomes
a parameter that can be null and counts as an empty one.

`combine` becomes `merge` for mappings that the role or the play reads only as a
whole: in a loop over their keys, as JSON or YAML, or in a condition. The
variables in it become maps of one type, so an empty one gets a type too:
`param options_custom: map[string] = {}`. If nothing reads the values one by one,
the type is `map[any]`. The converter reports nested mappings and mappings read
by field, such as `options.port`. It also reports an explicit `list_merge`
option. The defaults can hold only strings even when a caller supplies lists.

Keys must be strings. A computed key can use a default. When two keys
give the same string, the last value wins.

A map has no order of its own: a loop goes through its keys in ascending order.
Ansible keeps the order of the input, and a note says so. The values of a play
keep their order, because the input gives the keys.

### Results

| Ansible | Runcil |
|---|---|
| `r.stdout`, `r.stderr` | `r.text`, `trim(r.stderr)`. Ansible removes only the line breaks at the end |
| `r.stdout_lines` | `lines(r.text)` |
| `r.rc` | `r.exitCode` |
| `r.stat.exists` | `r.output has value` |
| `r.stat.isdir`, `isreg`, `islnk` | `r.output.kind == "directory"`, `"file"`, `"link"` |
| `r.stat.issock`, `r.stat.uid`, `r.stat.gid` | Linux socket test and numeric ownership. Guard ownership with `r.stat.exists` or a successful socket test. A missing path gives false for `r.stat.issock \| default(false)`. With these fields, mode is the four-digit text returned by the same call |
| `r.stat.size`, `r.stat.mode == "0644"` | `r.output.size`, `r.output.permissions == 0o644`, after a test of `exists` |
| `r.status`, `r.content`, `r.json` of `uri` | `r.statusCode`, `r.body`, `json.decode(r.body)` |
| `r.content \| b64decode` of `slurp` | `r.output`. With `default('')` before `b64decode`, a skipped read gives empty text. |

For an unconditional loop, `probes.results | map(attribute='stat.exists') | list`
gives one Boolean per `stat` call, including a false value for each missing
file. On a loop of ordinary `command` or `shell` tasks, use `stdout` or `rc`
as the attribute. An unguarded command skipped only in preview keeps its
position and gives empty text and status zero. Runcil uses the ordered
`iterations` of the step for these lists. Conditions, tolerated failures,
protected results, default values and other fields require manual review.

For a registered `command` or `shell` without `creates` or `removes`, a preview
skips the process. The converter adds `not run.dryRun` to the step's condition
and supplies empty output streams and status zero to later tasks. For example,
a guard on `scan.stdout_lines | length` sees an empty list. A task skipped by
its own condition still has no output field. A task with `check_mode: false`
and `changed_when: false` reads the real value in both modes. Keep these
explicit reads free of side effects.

A step with a condition, with `ignore_errors`, `creates` or `removes` can have
no result. The converter writes a value in its place, such as `r.text ?? ""` and
`r.exitCode ?? -1`; Ansible stops at an undefined variable there. Where the task
tolerates a failure it is `r.exitCode ?? 2`, because Ansible gives a program
that is not installed the status 2. Other uses of loop results are reported.

A task can also go through the results of an earlier loop in the same file:

```yaml
- stat: {path: "/srv/{{ item }}"}
  loop: "{{ sites }}"
  register: found
- file: {path: "/srv/{{ item.item }}", state: directory}
  loop: "{{ found.results }}"
  when: not item.stat.exists
```

The step goes through `found.iterations` with their positions, and takes the
element of the first loop from the list at the same position:

```rcl
param sites: list[string]

fs.stat "/srv/$item" as found:
    each: item in sites

directory "/srv/$(sites[position])":
    when: not item.output has value
    each: position, item in found.iterations
```

A list that stands in the first task gets a name for that. The results can have
`list` and `default([])` behind them. Another filter, such as `selectattr`, is
reported, because an expression of Runcil has no positions. So are a loop over
`include_tasks` or a role, and results of a task that becomes several steps.
In `until`, `failed_when` and `changed_when`, the registered name becomes
`result`. `changed` of a command is always true in
Ansible, or what `changed_when` gives, so `r is changed` becomes `true` or that
condition there. `until` becomes `failedWhen` with the opposite
condition, or nothing where it asks whether the command succeeded. A command
that failed still fails the task in Ansible when the condition is true:
`failedWhen` starts with `result.failed or` then, unless the condition is false
for each command that failed. Ansible makes no further try there, and Runcil
does; a note says so.

**Facts.** A remote play that gathers facts gets a `facts` step before
its tasks, even if none of them reads a fact. When the play uses the
result the step is `facts as system`. A read during a dry run can open
SSH too. Set `gather_facts: false` in the source to skip the initial
read. The flag may also refer to a Boolean set in the play variables,
as in `gather_facts: "{{ collect }}"` with `vars: {collect: false}`.
The converter reports a flag it cannot decide. An undefined variable
can stop even a local play before its first task.

Runcil does not run on FreeBSD, OpenBSD, NetBSD, Solaris and AIX, and Ansible
calls no system `Red Hat Enterprise Linux`. A comparison with such a name is
false, with a note, and a task whose condition is false for that reason is left
out. What it registers is the result of a skipped task: `r is changed` is false
and `r is skipped` true, and its other values are reported. A handler that is
left out shows a message in place of its work.

| Fact | Runcil |
|---|---|
| `ansible_distribution`, compared with a name | `system.os.id`: `RedHat` is `rhel`, `Ubuntu` is `ubuntu` |
| `ansible_os_family`, compared with a name, also after `\| lower` | `system.os.family`. With `\| lower`, Arch Linux gets the spelling `archlinux` used by Ansible |
| `ansible_distribution` and `ansible_os_family` in task text | A lookup by `system.os.id` or `system.os.family` gives the name that Ansible writes. The gathered dictionary uses `ansible_facts.distribution` and `ansible_facts.os_family` |
| `ansible_distribution_major_version` | `system.os.major ?? 0`, a number. Ansible has a text, and there `'10' >= '8'` is false. So a comparison with `<`, `<=`, `>` or `>=` and a text gets a note; one after `\| int` compares numbers in Ansible too |
| `ansible_distribution_version` | `system.os.version`. CentOS 7 gives `7`, and Ansible `7.9`. With `\| int` it is the major version, as Python reads `24.04` |
| `ansible_distribution_release` | `system.os.codename ?? ""`. Red Hat has none |
| `ansible_hostname`, `ansible_nodename` | `split(system.hostname, ".")[0]`, `system.hostname` |
| `ansible_check_mode` | `run.dryRun`. Use `--dry-run` for the counterpart of an Ansible run with `--check`. The play and its roles see the same mode. A guard can skip a probe of a service that is yet to start. A true guard still cannot make a dry run perform a write |
| `ansible_architecture`, `ansible_system` | `system.machine`, `system.kernel` |
| `ansible_kernel`, `ansible_facts.kernel`, `ansible_facts['kernel']` | `system.kernelRelease`, including the suffix of the running kernel |
| `ansible_connection`, compared with other connections than `ssh` and `local` | nothing: Runcil works over ssh or on the machine itself, so the answer is known, and a note says so |
| `ansible_service_mgr`, compared with `systemd` | `systemd.output != null` of a step `fs.stat "/run/systemd/system" as systemd` at the start, with a note |
| `ansible_pkg_mgr`, `ansible_facts.pkg_mgr`, `ansible_facts["pkg_mgr"]` | One `exec.read` on the Linux target at the start of the play. A role receives that value from the calling play. A call of a role that gives such a name another value gets a module of its own. A default of the role with the name of a fact is reported |
| `role_name`, `ansible_role_name` in a role | The name of the role as a text, as the call has it: `web/a` for `roles: [web/a]`. A variable with this name does not change it, as in Ansible. `ansible_role_name` of a role in a collection starts with the name of the collection |
| `inventory_hostname`, `group_names`, `ansible_host` | `host.name`, `host.groups`, `host.address ?? host.name` of the parameter `host: Host`, which a run over an inventory gives |
| `ansible_user`, `ansible_ssh_user` | `host.user` when set by the inventory. See [the login of a host](#the-login-of-a-host) |
| `inventory_hostname in groups['web']` | `"web" in host.groups`. Convert the playbook and its inventory together to check that the group exists |
| `inventory_hostname == groups['web'][0]` | Compare `host.name` with the first name in the original group. See [Inventories](#inventories) for limitations |

When a distribution, family or major version is compared with a list of
literals, `in` and `not in` accept `| list` and `| list()` on that list.
For example, `ansible_distribution in ['Debian', 'Ubuntu'] | list` selects
the same systems as the plain list. This rule does not turn a variable or
a string into a list of platform names.

The gathered dictionary takes precedence over a role default named
`ansible_facts`. A read of the package manager through such a default
is reported. Give the default its own name. An explicit dictionary in
the variables of a play, role or task can supply `pkg_mgr`, even when
the name that reads it comes first in the same mapping.

When a task writes `{{ ansible_distribution }} / {{ ansible_os_family }}`,
it needs the names that Ansible would write. For example, on a host with
ID `rhel` and family `redhat` both names are `RedHat`. On `opensuse-leap`
the names are `openSUSE Leap` and `Suse`. A filter such as `lower` on the
distribution applies to the name, so `rhel` gives `redhat`.

The converter uses a table of known names and reports its use. A role
gets the IDs from the play. On an unknown ID the first task to read
the name stops before the operation (`RCL4004`). A skipped task needs no
name. Write the expression in the task. An alias in play or role variables,
a role argument or a separate template file can require the name earlier
or in another scope. The converter reports these cases. As for the package
manager, a play without gathered facts needs an explicit value.

The package manager observation runs only when a task needs it, including
during preview and runs that select tags. Conversion embeds the observation
in `generated/package-manager.sh`. Changing a package tool later in the play
does not change the value seen by a subsequent role. A role converted on its
own takes the value as an input. An explicit variable can supply a value when
fact gathering is off. A cached fact or a later `setup` task needs review.

The observation supports the Debian, Red Hat, Alpine, Arch and SUSE families.
For example, the Red Hat check follows the target of `dnf` to distinguish
`dnf5` and recognizes a booted OSTree system. Where APT might belong to RPM,
a query for the owner of the executable can create a database, even during
preview. The observation stops in this case. It also stops on an unsupported
system. This translation does not select a manager for native package steps.

The kernel name and release come from the same observation on the target.
For example, `/lib/modules/{{ ansible_kernel }}` uses a release such as
`6.12.17-cloud-amd64` even on version `12` of the distribution. A role gets
the release from its caller. An explicit variable can supply a value when
gathering is off. Replacing `ansible_kernel` leaves the dictionary alone,
and replacing the dictionary leaves `ansible_kernel` alone. A play variable
such as `version: "{{ ansible_facts.kernel }}"` reads the value in scope
where each task uses it. The play can declare the dictionary after
`version`. A task's `vars` affect only that task. A value from `set_fact`
also applies to later tasks. The same rules apply to the package manager.
If a value from `include_vars` reads a fact that a task overrides, the
converter reports the conflict instead of freezing the earlier value.
A cached fact, a later `setup` task or a custom `gather_subset` needs
review.

Every other fact is reported, with `hostvars` and the other uses of `groups`.

`{% if %}` in a string becomes the same expression as `{{ a if b else c }}`, and
`{% set %}` the value of its name:

```yaml
- copy:
    dest: /etc/app.conf
    content: "listen {% if tls %}443{% else %}{{ port }}{% endif %}\n"
```

```rcl
param tls: bool
param port: int

file "/etc/app.conf":
    content: "listen $("443" if tls else "$port")\n"
```

- The line break after a tag goes, as in a template, and Ansible adds those that
  are missing at the end of the string.
- A string that is one `{% if %}` has the type of its values. If they have
  different types, it is reported.
- Without `{% else %}`, such a string is `None` in Ansible where the condition is
  false, and an empty text in the scenario. A note says so.
- A one-line string with literal text outside a loop can repeat text and
  insertions over a list. For example, `options:{% for n in names %} --name={{ n }}{% endfor %}`
  uses a list comprehension and `join`. A filter after the list can select
  items. The loop variable is local to its loop. A variable from the task
  still reads the task item even when a nested loop uses the same name.
  An empty list adds no text. Calling `.items()` on a list is an error.
- A one-line string can also read a mapping with fixed keys in a known order.
  `ports:{% for k, v in ports.items() %} {{ k }}={{ v }}{% endfor %}`
  keeps the input order. `ports | dictsort` sorts the keys without regard
  to case. Both loop names are local. As in a template file, a loop over
  values of different scalar types can print them directly. A condition
  or calculation on those values needs a common type.
- If successive records have the same keys in different orders, the
  converter reports a loop that needs the original order. This applies
  to `.items()` and `dict2items`, including loops in template files.
  An explicit `dictsort` can establish an order unless keys tie after
  case folding, as `A` and `a` do. Ansible preserves the input order of ties.
- A bare loop, a mapping with unknown keys, nested blocks inside the loop,
  a loop that reads `loop.index` and loops in multiline strings are reported.
  For these layouts, see the rules for template files below.

## Templates

A file of `templates/` becomes a file `templates/<name>.rclt` and a `template`
of the scenario. The template gets every value that it reads as a parameter. A
block that holds whole lines becomes a section, and a block inside a line an
expression. A section gives no line where the block of Ansible writes nothing. A
file without marks of Jinja2 is copied to `files/` and stands as `@embed(...)` in
the step, and so does one that has only comments `{# #}`: these go, as in every
template.

- The module `template` removes the line break after a tag, and the
  converted template does the same. So a line that ends with a tag is joined
  with the next one, also where the author of the playbook did not expect it.
- `{% set name = value %}` gives no variable. The value stands in the place of
  the name wherever the template reads it. A name that the branches of an `if`
  set becomes a value with `if` and `else`, and one that a loop sets has its old
  value after the loop, as in Jinja2. A `set` with a block, with several names
  or for a field of a `namespace` is reported, and so are a value that changes
  with a method such as `append`, a value that reads a name which a loop uses
  again, and one that grows too long.
- A loop over a list that forms a section can read `loop.index` and
  `loop.last`. The index starts at one and only the last position has
  `loop.last` set to true, even when two sites have the same value.
  The list can be a name, a literal or a supported expression such as
  `sites | default([])`. In `{% for site in sites | sort %}`, positions
  refer to the sorted list. These fields are reported for a condition
  on the loop such as `for site in sites if site.enabled`,
  a loop inside a line or another loop, or a loop over a mapping.
- `{% for key, value in options.items() %}` and `options | dictsort` become a
  section with a list of entries when the keys and their order are fixed.
  When a caller can supply different keys, `each: key, value in options` visits
  the keys in code point order. The converter warns when that can change the
  order of the output. `dictsort` with arguments is
  reported, and so is a loop inside of a line over a map of mappings.
- A loop over a fixed record can print strings, integers and Booleans together.
  For instance, with `options: {port: 9000, mode: fast, enabled: false}`,
  `{% for k, v in options.items() %}{{ k }}={{ v }} {% endfor %}` writes
  `port=9000 mode=fast enabled=False `. This works for literal text and
  direct insertions of `v`. A loop filter such as `if k != 'port'` or an
  insertion such as `{{ k | upper }}` can still use the key. Keys can include
  punctuation. The template receives the ordered pairs, so `a.b` and `a-b`
  stay distinct.
  A loop filter, condition or expression that
  needs different value types is reported. In particular, a test of `v` must
  see the Boolean `false` instead of the nonempty text `False`.
- The text of a macro stands at the place of each call, with the values of the
  arguments. The call has to be alone between `{{` and `}}`. A macro that calls
  itself, or that uses `varargs`, `kwargs` or `caller`, is reported.
- `{% include %}` with a fixed name gives the text of the file at its place, and
  `{% import %}` and `{% from %}` give its macros. The result has no file for
  them.
- `{% raw %}` gives its text as it is, in a playbook too.
- The lines of a block have the spaces that Ansible writes. `$[...]` puts its
  spaces before every line, and Ansible indents only the first line of a value.
  So the spaces stand in the text of the section where a value in it can bring a
  line break.
- Ansible adds line breaks until the file has as many at its end as the
  template. Where that depends on the value in the last line, the line becomes
  the section `last_line`: `{{ extra_config }}` at the end gives no line if the
  value is empty. A file for which the converter cannot tell the number, such as
  one that has only blocks and an empty line after them, gets a note.
- A value with a line break in a line that has other text, such as
  `User={{ user }}`, fails with `RCL4014` when the program runs. Ansible writes
  the second line to the file. An insertion alone on its line takes every text.
- `{{ ansible_managed }}` is the text `Ansible managed`.
- Other tags such as `call`, `extends` and `filter`, other uses of `loop`
  and a template outside the directory of the playbook stop conversion
  of that task.

## Inventories

An inventory in the INI or the YAML form becomes an inventory file of Runcil
with the name of the input: `hosts` and `hosts.ini` give `hosts.yaml`. The
files of `group_vars/` and `host_vars/` next to the inventory, and next to the
playbooks of the same command, go into it: the ones that Ansible reads, in its
order. For the group `web` that is the directory `web/` or else the first of
`web`, `web.yml`, `web.yaml` and `web.json`; in a directory, the files with one
of these endings or without one, also in the directories below. So a backup
such as `main.yml.bak` is not read. Name both in one command:

```sh
runcil convert site.yml production.ini -o converted
runcil run --inventory converted/production.yaml --limit web converted/site.rcl
```

A run of the playbook itself takes the inventory as it is:
[Running over the hosts of an inventory](ansible.md#running-over-the-hosts-of-an-inventory).

| Ansible | Runcil |
|---|---|
| A host, a range such as `web[01:10]` | An entry of `hosts` for each host |
| `ansible_host`, `ansible_port`, `ansible_user` or `ansible_ssh_user` | `address`, `port`, `user`. A user or a port that every host has goes to `defaults` |
| Groups and `children` | `groups` of the host includes its own groups and their parents. Converting an inventory alone includes `all` if it has variables |
| Variables of a group or a host | `vars` of the group or the host |

**Group membership.** Run the original playbook with its Ansible inventory
or convert one playbook and one inventory together. Every explicit host
belongs to `all`. A host without another group belongs to `ungrouped`.
`group_names` excludes `all`. An implicit `localhost` in a multi-play
run belongs to neither group and still inherits the variables of `all`.

Both `inventory_hostname in groups['web']` and its negation need an
existing group, which can be empty. A missing group stops conversion.
The test needs the current host name. Rename a variable that overrides
`inventory_hostname` or a loop variable that hides `groups`. A task
or play that supplies its own `group_names` tests that list instead.
Avoid using `inventory_hostname`, `inventory_hostname_short` or
`group_names` for an inventory variable or a role default. The converter
reports conflicting reads. A role called with and without overrides
reads the values for each call. A variable of the play can refer to an
override declared later in the same mapping.
Use brackets for names such as `items` because `groups.items` names a
dictionary method. A local run of the playbook on implicit `localhost`
without an inventory knows only `all` and `ungrouped`. A playbook
converted alone cannot check group names.
In a template, group tests use separate parameters. A variable named
`in_web` keeps its value alongside `inventory_hostname in groups.web`.
Keep the paired output together and convert again after changing the
inventory. These rules do not change native inventory defaults.

**First and last hosts.** Compare `inventory_hostname` on either side
of `==` or `!=` with `groups['web'][0]`, `groups.web[-1]`, `groups.web | first`
or `groups.web | last`. The converter reads the original group before
`--limit` and puts the selected name in the generated comparison. For
example, if `web` lists `zulu` then `alpha`, limiting the run to `alpha`
leaves no host that satisfies `inventory_hostname == groups.web[0]`.

Use one playbook with its original static inventory. The group must be
nonempty, without children, and have a known order. As for `serial: 1`,
`all` needs one flat group that lists every host. The comparison does
not require a one-host batch or change the execution order. A single
explicitly local host still requires `--allow-local-inventory` for direct
execution. Convert again after changing the inventory. Other indices and a comparison
whose group order cannot be determined are reported.

**Host names.** In a YAML inventory, quote host and group names that YAML
would read as other types. Write `"no"`, `"123"` or `"2026-03-01"`. An
explicit `!!str` also works. In INI those names need no quotes. Use a
mapping under a host or leave its value empty if it has no variables.
Write group variables as a mapping under `vars`. For a single name
without a value, write `vars: {label: null}` in place of `vars: label`.
Conversion and a direct run stop on a name or entry that could cause
Ansible to stop reading the group. Otherwise later hosts could run by
mistake.

If a range starts with a padded number, write both ends with the same
width. `web[01:05:2]` gives `web01`, `web03` and `web05`. `web[01:5]` is
an error. Letter ranges run from `a` through `z` and then `A` through `Z`.
For example, `node[z:A]` gives `nodez` and `nodeA`.

**Child groups.** A group can have several parents. In INI, give each
group a `[name]` or `[name:children]` section. It can come after the first
reference or `[name:vars]`. Write a comment as `web # text` after a child name.
Ansible already puts `ungrouped` under `all`. You can list it there.
Conversion and a direct run stop on a cycle, an undefined group, `all` as
a child, `ungrouped` below another parent or children of `ungrouped`.
Ansible manages membership in those two groups. Treating them as ordinary
children could send a play to additional hosts. A group or section with
a YAML null value, including `!!null null`, is empty.

A variable that an inventory sets decides about the parameters of the
scenario. It gives the parameter its type, also for a list of mappings. A
default of a role that the inventory sets becomes a parameter of the scenario,
so that the run can give it.

**Which value wins.** Ansible merges the variables of groups by the depth of
the groups and `ansible_group_priority`, and files win over the inventory.
Runcil merges groups by their names. Where that gives a host another value, the
host gets the value of Ansible as its own.

**Values of the INI form.** The converter reads them as Ansible does: a
literal of Python is a value (`80`, `True`, `['a', 'b']`), and everything else
is a text (`true`, `yes`, `0644`). That holds under `[group:vars]` too, though
the documentation of Ansible says that values are strings there: the program
reads literals. A comment after a literal is no part of it. What
Python reads as a value without a form in YAML, such as the tuple `80,443`, is
reported.

**References.** The converter reads simple names such as `"{{ port }}"`
after it has merged the variables of each host. A complete reference keeps
the type of its value, including lists and mappings. A reference inside
text, such as `"http://{{ domain }}:{{ port }}/"`, inserts a scalar as text.
A group that sets such a value can give each host a different result.
The result goes in the variables of the host. A computed `ansible_host`
or `ansible_ssh_host` must give a single literal name or IP address.

The output stores the values at conversion time. Regenerate it when the
inputs change. A variable set later by a play or a command line cannot
recompute a stored value. The converter does not run Jinja, look up
environment variables or read the connection settings to expand a name.

These places are reported:

- an expression that does not resolve to data, including a missing name,
  a cycle, a filter, a reference to a magic variable or an expansion
  that exceeds the depth or size limit;
- a value under a vault. The variable becomes a `secret` of the scenario, and of
  each role that reads it, and no host has a value for it in the inventory. So
  does a variable whose value reads such a variable. The names in a file that is
  under a vault as a whole are not known: a variable that no file sets becomes a
  secret if its name starts with `vault_`. For any other one, the note names the
  file. A run takes one value of a secret for all its hosts;
- passwords such as `ansible_password`: the run asks for them;
- a name of a host or a group with other characters than letters, digits, `.`,
  `-` and `_`, and a host with the name of a group;
- the other variables `ansible_*` of the connection. A note says how a run
  gets a key file, and that `ansible_python_interpreter` and the variables of
  `become` are left out.

A program that writes an inventory is not run, and a directory of inventories
is not read: name each file.

### The login of a host

A task such as `copy` to `/home/{{ ansible_user }}/.profile` needs the
login that the inventory gives the host. A run reads `host.user` for either
spelling, also in a role or a template. A different SSH login from `--user`,
the user of the controller and the account that runs a task with `become`
do not supply or replace that value.

The converter compares the two names after merging the variables of the
groups and the host. If both are set, they must agree. Give a nonempty
literal login or omit the variable. A numeric account is written as text.
With neither name set, `is defined` is false and `default('deploy')` gives
`deploy`. A chain of play variables such as `login` and `home` can pass
that absence on to the task. A task that needs the value without a fallback fails before
acting on that host. A skipped task does not require the value.

### A single local host

An inventory with exactly one host and a literal `ansible_connection: local`
describes work on this machine. Convert it with the playbook to get an
argument file for that play. Review both files before running the result.

```sh
runcil convert site.yml hosts.yml -o local
runcil run local/site.rcl --args-file local/hosts.args.yaml --dry-run
```

The play must select the host, one of its groups or `all`, without a
remote connection. You can write a single literal target as a string or
a one-element list. The file includes only public values the scenario takes,
including the parameters of embedded roles. Give a local login only with
a play that reads it. It goes into the `host` argument as data and grants
no permission to run locally. A value the play sets takes
precedence over the inventory. Mapping keys must be strings at every depth.
Converting the inventory alone gives
all its public arguments. Omit unused ones before passing such a file to a
scenario. Keep secrets in a separate secret source. Unsupported connection
variables and vaulted inputs prevent this export.

This form produces no SSH inventory. A direct run of a playbook with
`--inventory` still refuses to use an inventory variable to switch from
SSH to the local machine.
