# Converting Ansible playbooks

`runcil convert` turns Ansible playbooks into Runcil scenarios. You run it
once, read the result and then own it. It follows `spec/tool.md`, section
"convert", of the specification.

```sh
runcil convert site.yml -o converted
runcil convert web.yml db.yml -o converted
```

The command reads the input as data. It evaluates no expression, runs no
program, connects to no machine and needs neither Ansible nor Python. It
writes below the output directory and replaces no file there.

## The result

- A play becomes a scenario file. `site.yml` with one play gives
  `site.rcl`. With several plays it gives `site-1.rcl`, `site-2.rcl` and so
  on, in the order of the plays.
- The name of the play becomes the summary of the file, and the hosts of the
  play are named in its description. A run over an inventory selects the
  hosts: `runcil run --inventory hosts.yaml --limit web site.rcl`.
- Every task becomes one or more steps, in the order of the source.
- What is not converted becomes a step `fail "Not converted: reason
  (file:line)"`, with the text of the task as comments above it, under the
  tags and the `when` of the task. The scenario then runs up to that place
  and stops. Where there is a form to write instead, the reason names it.
- Every file has its canonical text and passes `runcil check --os linux`.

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
| `loop`, `with_items`, `with_list` | `each: item in ...`; `with_items` flattens one level |
| `register: r` | the step is bound to `r` with `as`; a name that is set again becomes `r_2` |
| `notify` | `notify`, with the handlers found by `name` and by `listen` |
| `become: true` | the session `sudo` before every step on the host |
| `become_user: u` | a declared session `become_u: sudo:` with `user: "u"` |
| `ignore_errors: true` | `policy: allowFail: true` |
| `failed_when`, `changed_when` | `policy: failedWhen` and `changedWhen` |
| `retries`, `delay`, `until` | `policy: attempts` (retries + 1, 4 without retries, as Ansible tries 3 times again), `delay` (5s by default) and `failedWhen` with the opposite condition |
| `tags` of a task | `@tags(...)` before the step |
| `tags` of a block | `@tags(...)` before the group, or before each step if the block becomes a list of steps |
| `tags` of a play | `@unit.tags(...)` at the start of the file |
| `vars` of a task or a block | the values are put into the arguments |
| `vars` of a play | a `values` block. Ansible evaluates a value where it is used: where a task sets a variable that the value reads, the converter puts the value in there |
| `environment` | `env` of `exec` and `sh`. Another module of a task or a block with an environment is reported; for that of a play the report has a note |
| `delegate_to: localhost` | the session `local` before the step |
| `block` without `rescue` and `always` | a `group` with the name of the block. A block without a name, and one whose `register` or `set_fact` is read after it, becomes a comment and its tasks, with its keywords on each of them. Ansible evaluates the condition of a block for each of its tasks: a task that sets a variable that the condition reads, also through another variable, is reported |
| `block` with `rescue` or `always` | a `group` with `on failure` and `always`; with `rescue`, `policy: allowFail: true` |
| `handlers` | `handler` declarations. Of two handlers with one name, `notify` finds the last. Ansible runs the notified handlers at the end of `pre_tasks`, `tasks` and `post_tasks`, a scenario once at its end: a section that notifies a handler and has another section after it is reported |

A variable that the playbook does not define, such as one of the inventory,
becomes a parameter, with a note. A value under `!vault` becomes a `secret`
parameter and is reported. A name that is set inside a group cannot be read
after it, and such a use is reported.

These keywords are reported, because the language has nothing that means
the same: `async` and `poll`, `run_once`, `serial`, `strategy`, `throttle`,
`order`, `any_errors_fatal`, `max_fail_percentage`, `delegate_to` another
host than `localhost`, `local_action`, `loop_control`, `no_log`,
`vars_files`, `vars_prompt`, `remote_user`, `port`, `connection` other than
`local` and `ssh`, `become_method` other than `sudo`, and the other loops
`with_*`. `--forks` and `--max-failures` of a run over an inventory choose
how the hosts run.

A name that `register` or `set_fact` gave wins over the `vars` of a task and a
block, and these win over the variables of the play, as in Ansible.

## Tags

`runcil run --tags` and `--skip-tags` select the steps as `ansible-playbook`
does. No parameter and no condition is written for a tag.

- `always` and `never` are the same tags. In Runcil, only a tag of the list
  with `never` lets the step run. So a step with `never` gets every tag that
  Ansible gives it in its own list, and the group of a block with `never` gets
  no tags.
- The step `facts` gets `@tags(always)` in a scenario with tags, because
  Ansible reads the facts in every run.
- A tag whose text is no symbol gets `_` in the place of each character that
  a symbol does not have, and before a digit at the start: `stage:prod` is
  `stage_prod` and `2fa` is `_2fa`. A note names both.
- `values` has no tags, so a `set_fact` with a tag gives its value in every
  run, and a note says so. It is reported if it sets a name again, or has the
  tag `never`.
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
- A date with a time of day and without quotes is reported.
- `!!int`, `!!float`, `!!bool`, `!!str` and `!!null` decide the type. `!unsafe`
  makes a text of `{{ }}`, also in a list and a mapping below it. A value
  under another tag is reported.
- A merge key `<<` is replaced by the entries that it names.
- The values of `key=value` arguments are texts, so `msg=null` is the text
  `null` and `mode=644` an octal mode. Their escapes, such as `\n`, are read.
- `set_fact` with the text `yes`, `no`, `true` or `false` is reported: it is a
  Boolean before ansible-core 2.19 and a text since.
- A condition that reads a text is reported: for Jinja2, `"no"` is true.
- `"{{ x }}\n"` ends with one line break in Ansible, also if the value of `x`
  ends with one. The converter knows this only for a value of the input: it
  writes `"$(x)\n"` for a parameter.

## Modules

The modules are the basic subset of `design/ansible.md`, section 2.
`ansible.builtin.` before a name is the same module. Every option that a row
does not name is reported.

A path must be a whole one. Ansible puts a home directory in the place of `~`
and the environment in the place of `$HOME` in a path and in the words of
`command`, and reads a relative path from the directory where the module
runs. Runcil does none of this, so such a path or word is reported.

| Module | Runcil | Options |
|---|---|---|
| `apt`, `dnf`, `yum`, `package` | `package` | `name` (a list, a string with commas, or `name=version` for `apt`), `state` (`present`, `installed`, `latest`, `absent`, `removed`), `update_cache` as `refresh`. `cache_valid_time` is left out, because `package` refreshes the index only before a change. A version in a list of names, a pattern, a file, a URL and a group of packages are reported. So is `state: latest` with `notify`: `package` cannot tell whether it upgraded something. `apt` with only `update_cache` becomes `exec "apt-get update"`. `name: "*"` with `state: latest`, and `upgrade: yes` or `safe` of `apt`, become `package.upgrade`; `upgrade: full` and `dist` become `package.upgrade` with `allowRemove: true`. Without `allowRemove` the operation stops if the upgrade would remove a package, also one that a package with another name replaces; `dnf` and `yum` of Ansible make that replacement, so the converter writes a note for `name: "*"` of `dnf`, `yum` and `package` |
| `service`, `systemd` | `service`, `service.restart`, `service.reload` | `name`, `state` (`started`, `stopped`, `restarted`, `reloaded`), `enabled`. `daemon_reload` adds `systemd.reload` of `std/systemd` before. `scope` other than `system`, `masked` and `daemon_reexec` are reported |
| `template` | `file` | `src` (a file of `templates/`), `dest` and the options of `copy`. `lstrip_blocks: yes` and `trim_blocks: no` are reported |
| `copy` | `file` | `dest`, `content`, `src` (a file of `files/` next to the playbook, copied to `files/` of the result and declared as a resource), `owner`, `group`, `mode`, `validate`, `backup` (as `<dest>.bak`). `remote_src` and `force: no` are reported |
| `file` | `file`, `directory`, `link` | `path`, `state` (`file`, `directory`, `link`, `absent`), `owner`, `group`, `mode`, `src` of a link. `recurse`, `touch` and `hard` are reported. The converter cannot see what the path names: without `state` it writes `file`, and for `absent` a `file` with `state: "absent"`. Both fail on a directory, and then the step is a `directory`. `directory` gives the owner and the mode to the last directory only, Ansible also to the ones that it makes on the way |
| `lineinfile` | `file.line` | `path`, `line`, `regexp` as `pattern`, `search_string` (escaped into `pattern`), `state`, `create`, `owner`, `group`, `mode`, `validate`, `insertafter: EOF`. Other places, `backrefs` and `backup` are reported |
| `blockinfile` | `file.block` | `path`, `block` (an empty one is reported), `marker` (Ansible's marker is written out, so the blocks that Ansible wrote are found), `state`, `create`, `owner`, `group`, `mode`, `validate` |
| `command` | `exec` | the command line, `cmd`, `argv`, `chdir` as `workdir`, `creates`, `removes` (a pattern such as `app-*` is reported), `stdin`. A word that a line would have to escape makes the command a list of words. Ansible splits the line after it puts the values in: text that the input gives, also in a variable such as `opts: "--port {{ port }}"`, is split, and what a parameter brings stays one word |
| `shell` | `sh` | the script, `cmd`, `chdir`, `executable` as `shell`. `sh` stops a script at the first command that fails, and Ansible goes on: a script of several commands without `set -e` gets the line `set +e`. With `creates` or `removes` it becomes `exec ["/bin/sh", "-c", script]` |
| `user` | `user` | `name`, `uid`, `group`, `groups`, `append`, `shell`, `home`, `system`, `state`. The home directory of a system account is made by Ansible and not by `user`: a note says so, unless the task has `create_home: no`. For another account `create_home: no` is reported, and so are the password options |
| `group` | `user.group` | `name`, `gid`, `system`, `state` |
| `authorized_key` | `openssh.authorizedKey` of `std/openssh` | `user`, `key` (one key; a URL is reported), `state`. `exclusive` and `manage_dir: no` are reported |
| `apt_repository` | `apt.repository` of `std/apt` | `repo` (`deb [arch=...] url suite components`), `filename` as `name`. The next `apt` step refreshes the index, as `apt_repository` does, unless the task has `update_cache: no`. The file is `<name>.sources`: remove the `<name>.list` that Ansible wrote |
| `yum_repository` | `yum.repository` of `std/yum` | `name`, `baseurl`, `description`, `gpgkey`, `gpgcheck`, `enabled` |
| `get_url` | `net.download` | `url`, `dest` as `to`, `mode`, `checksum` (`sha256:` only), `url_username`, `url_password`. The file is fetched and compared every time, unless it has the checksum |
| `uri` | `http.get`, `http.post`, `http.put`, `http.patch`, `http.delete` | `url`, `method`, `status_code` as `expect` (200 without it, as in Ansible), `body` (raw), `url_username`, `url_password` |
| `stat` | `fs.stat` | `path` |
| `slurp` | `fs.read` | `src` |
| `debug` | `message` | `msg`, `var`. The result of a command shows its output, a list and a mapping their JSON |
| `fail` | `fail` | `msg` |
| `pause` | `sleep` | `seconds`, `minutes`. A prompt is reported |
| `set_fact` | `values` | the variables; with a condition, a loop or `cacheable` it is reported |
| `setup` | `facts` | without options |
| `reboot` | `reboot` | without options |

`apt_key` is reported: give the key to `apt.repository`. Roles,
`include_role`, `import_role`, `include_tasks`, `import_tasks` and
`import_playbook` are reported for now.

## Expressions

The converter reads the expressions of Jinja2 in strings, in conditions and
in templates, and writes them as expressions of Runcil. It evaluates nothing.

| Jinja2 | Runcil |
|---|---|
| a name, `a.b`, `a['b']`, `a[0]`, a literal, a list, a mapping | the same |
| `==`, `!=`, `<`, `<=`, `>`, `>=`, `and`, `or`, `not`, `+`, `-`, `*` | the same; `0 < a < 5` becomes `0 < a and a < 5`, and `+` of two lists `concat` |
| `a / b` | `convert[float](a) / convert[float](b)`, as Python divides; `(a / b) \| int` becomes `a / b` |
| `a ~ b`, `"text {{ a }}"` | `"$a$b"`, `"text $a"` |
| `a in b` | `a in b` for a list, `contains(b, a)` for a text |
| `x if c else y` | the same |
| `x is defined`, `x is undefined` | `x has value`, `x is null` for a variable; `is present`, `is missing` for a field |
| `x is none` | `x is null` |
| `r is changed`, `r is failed`, `r is skipped` | `r.changed == true`, `r.failed`, `r.skipped` |
| `r is succeeded` | `r.succeeded`; `not r.failed` for a step that can be skipped, because Ansible counts a skipped task as succeeded |

| Filter | Runcil |
|---|---|
| `default(d)` | the default of the parameter, else `x ?? d`. `default(d, true)` becomes `x if x != "" else d` |
| `default(omit)` | the option gets a value that can be missing, such as `item.mode`, or `args.mode` for a parameter |
| `lower`, `upper`, `trim`, `replace`, `join`, `split`, `length` | `lower`, `upper`, `trim`, `replace`, `join`, `split`, `len`. `split` needs its separator |
| `first`, `last` | `x[0]` and `x[len(x) - 1]`, or `last(...) ?? ""` |
| `int` | `parse[int](x)`. It fails for a text that is no number, where Jinja2 gives 0 |
| `string` | an insertion |
| `bool` | the Boolean itself, or `lower(x) in ["yes", "on", "1", "true"]` |
| `to_json`, `to_yaml` | `json`, `yaml`. The text has other spaces than that of Python |
| `from_json`, `from_yaml` | `json.decode`, `yaml.decode`, whose fields are compared with a value |
| `b64encode`, `b64decode` | `base64.encode`, `base64.decode` |
| `basename`, `dirname` | `regex.replace` with a pattern |
| `unique`, `sort` | `unique`, `sort`. `sort` puts capital letters first, where Jinja2 ignores the case; a note says so |
| `regex_replace`, `regex_search` | `regex.replace`; `regex.find`, or `regex.matches` in a condition. A pattern outside of the subset of RE2 that Runcil has is reported |

Every other filter, test and function is reported, and so are lookups,
methods of Python, `if` without `else`, `//`, `%` and `**`, a comparison of a
number with a text, and a list or a mapping in a text.

**Conditions.** A text is true if it is not empty and a list if it has an
element, as in Jinja2: `when: name` becomes `when: name != ""`. ansible-core
2.19 accepts only a Boolean there.

**Variables.** A variable that nothing in the playbook defines becomes a
parameter. Its default is that of the filter `default`, if every use gives
the same one. With several defaults, or with a test for `defined`, the
parameter can be null. Its type is that of the default, else the one that a
use needs, such as `int` for a comparison with a number, else `string`. An
empty list of the playbook becomes a parameter with the default `[]`, because
the list does not say what its elements are: they are strings, unless a use
needs another type. A list of mappings with different keys gets a `type` with
optional fields.

**Results.**

| Ansible | Runcil |
|---|---|
| `r.stdout`, `r.stderr` | `r.text`, `trim(r.stderr)`. Ansible removes only the line breaks at the end |
| `r.stdout_lines` | `lines(r.text)` |
| `r.rc` | `r.exitCode` |
| `r.stat.exists` | `r.output != null` |
| `r.stat.isdir`, `isreg`, `islnk` | `r.output.kind == "directory"`, `"file"`, `"link"` |
| `r.stat.size`, `r.stat.mode == "0644"` | `r.output.size`, `r.output.permissions == 0o644`, after a test of `exists` |
| `r.status`, `r.content`, `r.json` of `uri` | `r.statusCode`, `r.body`, `json.decode(r.body)` |
| `r.content \| b64decode` of `slurp` | `r.output` |

A step with a condition, with `ignore_errors`, `creates` or `removes` can
have no result. The converter writes a value in its place, such as
`r.text ?? ""` and `r.exitCode ?? -1`; Ansible stops at an undefined
variable there. The results of a loop are reported. In `until`, `failed_when`
and `changed_when`, the registered name becomes `result`. `until` becomes
`failedWhen` with the opposite condition, or nothing where it asks whether the
command succeeded.

**Facts.** A play that reads a fact gets the step `facts as system` at its
start.

| Fact | Runcil |
|---|---|
| `ansible_distribution`, compared with a name | `system.os.id`: `RedHat` is `rhel`, `Ubuntu` is `ubuntu` |
| `ansible_os_family`, compared with a name | `system.os.family` |
| `ansible_distribution_major_version` | `system.os.major ?? 0` |
| `ansible_distribution_version` | `system.os.version`. CentOS 7 gives `7`, and Ansible `7.9` |
| `ansible_distribution_release` | `system.os.codename ?? ""`. Red Hat has none |
| `ansible_hostname`, `ansible_nodename` | `split(system.hostname, ".")[0]`, `system.hostname` |
| `ansible_architecture`, `ansible_system` | `system.machine`, `system.kernel` |
| `inventory_hostname`, `group_names`, `ansible_host` | `host.name`, `host.groups`, `host.address ?? host.name` of the parameter `host: Host`, which a run over an inventory gives |
| `inventory_hostname in groups['web']` | `"web" in host.groups` |

Every other fact is reported, with `hostvars` and the other uses of `groups`.

## Templates

A file of `templates/` that has only expressions, `{% if %}` and `{% for %}`
becomes a file `templates/<name>.rclt` and a `template` of the scenario. The
template gets every value that it reads as a parameter. A block that holds
whole lines becomes a section, and a block inside a line an expression. A
file without marks of Jinja2 becomes a resource.

- The module `template` removes the line break after a tag, and the
  converted template does the same. So a line that ends with a tag is joined
  with the next one, also where the author of the playbook did not expect it.
- `{{ ansible_managed }}` is the text `Ansible managed`.
- Every other tag, such as `set`, `macro`, `include` and `raw`, the variable
  `loop`, a loop over the items of a mapping, and a template that is not in
  the directory of the playbook make their task not converted.
