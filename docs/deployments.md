# Linux deployment acceptance for 0.1

A deployment starts at a playbook and includes its inventory, roles, handlers,
files, prerequisites and every targeted host. It earns one pass when Ansible,
the direct Runcil entry and the generated scenario agree through preview,
apply and a second apply. A converter test or a count of individual modules
cannot establish that result.

## Selection

[The fixed sample](../tests/deployments/projects.tsv) has 80 public projects,
one owner and one playbook per project. There are 20 in each group.

| Group | Task | Targets |
| --- | --- | --- |
| server | Set up or maintain a Linux server | One |
| fleet | Set up or maintain Linux servers | Multiple |
| app | Install or update an application | One |
| rollout | Deploy an application or service across machines | Multiple |

The sample was frozen on December 30, 2026, before running the converter.
The project ID is its position in a shuffled list. Each row pins a revision
and the Git blob of its entry point. The target count is a floor inferred
from host patterns and topology. The complete inventory for the replay can
require more hosts.

The source was public GitHub repository search ordered by descending stars,
100 results per page. Each query used `archived:false fork:false stars:>=5
pushed:>=2025-01-01 is:public`. The table gives the pages taken from page one.

| Search terms | Pages |
| --- | ---: |
| `topic:ansible-playbook` | 3 |
| `topic:ansible-playbooks` | 1 |
| `topic:ansible topic:linux` | 2 |
| `topic:ansible topic:deployment` | 1 |
| `topic:ansible topic:self-hosted` | 1 |
| `topic:ansible topic:devops` | 3 |
| `topic:ansible topic:provisioning` | 1 |
| `topic:ansible topic:homelab` | 1 |
| `ansible in:name language:YAML` | 2 |
| `ansible in:name language:Jinja` | 7 |
| `topic:ansible topic:docker` | 3 |
| `topic:ansible topic:ubuntu` | 2 |
| `topic:ansible topic:debian` | 2 |
| `topic:ansible topic:hardening` | 1 |
| `topic:ansible topic:kubernetes` | 3 |

After deduplication by repository ID, excluding the previous role study and
projects outside system administration left 1,617 projects. Order them by
SHA-256 of the UTF-8 bytes of `runcil-0.1.0-linux-deployments-2026-12-30`,
a newline and the lowercase owner and repository separated by a slash.
Look for conventional YAML entry points in the root and deployment
directories. Prefer site, playbook, deploy, install and setup files.
Static inspection found 545 candidates with playbook structure.

[The screening record](../tests/deployments/screen.tsv) records the first
280 decisions and 265 candidates held in reserve. Its source hash covers the
case-sensitive project, revision, path and blob separated by tabs, without a
trailing newline. Classify by purpose and topology. Exclude individual tasks,
workstations, tutorials, hardware and projects outside the four groups.
Take at most four deployments with the same goal in one group. Exclude a
second project from an owner already represented, a repeated blob and an
entry for a full group. Keep the reserve separate. Do not substitute a
reserve for an unsupported or hard-to-run entry.

Search results change. Use the committed selection to reproduce this sample.
The public projects favor popular repositories with conventional layouts.
The four groups have equal weight by design. A score describes this sample
and gives no estimate of the prevalence of a feature across all Ansible
users. A common missing operation blocks acceptance independently of the
score.

## Choosing the reference before a comparison

The migration test asks whether Runcil can run an existing deployment.
The author's playbook may use syntax that a later controller removed.
Keep the original sources and all 80 entries. Keep the tests of frequent
tasks separate.

1. Read the manifests, locks, CI and documentation at the selected
   revision. Use the author's exact version of Ansible. If an Ansible
   distribution bundles a specific core, record both. Otherwise, when
   there is no exact version, use the latest compatible stable version.
   Honor the author's constraints. Work from newer releases to older
   ones using the unmodified sources and the reference controller alone.
   A syntax check can rule out a version. It cannot prove a deployment.
2. Record the choice in `tests/deployments/controllers/<id>.json`.
   Copy `id`, `revision` and `blob` from the selection. Set `basis` to
   `author` or `latest-compatible`. Give the exact `core` and `python`
   versions and the SHA-256 of each named dependency. Include the
   controller image, archives, collection versions and external roles
   where applicable. Explain the evidence and version exclusions in
   `reason`. Record remaining constraints in `limitations`. Pin target
   artifacts and review the inventory before comparing the three paths.
3. Keep the author's exact dependencies even when their declared version
   constraints conflict. Add an `unsupported` list to the pin describing
   each deviation from published support. A warning is allowed. Require
   the original project to run in full and check the resulting systems
   independently as described below. An unresolved choice, failed source
   run, missing dependency or unsupported common task earns no credit.
4. Merge the reference before comparing Runcil. CI rejects deletion or
   replacement of existing pins and a change that adds pins together with
   new migration evidence. Never select a release based on a Runcil
   result. Historical spellings belong in the converter.

Run `python3 -B tests/deployments/check.py --references` to list the
recorded controller versions and the SHA-256 of each exact pin file.
Match the controller and dependency digests in the lab before recording
that pair in the trace. Review the raw invocation logs and image metadata.
The verifier checks the records. It cannot establish when a private lab
ran a command. Freeze the choice in the repository first. CI checks the
first parent of the tested merge, even when the branch started earlier.

### Projects outside the declared support range

For p0088, the SSH setup uses a list for `vars`, removed in core 2.18.
The [pin](../tests/deployments/controllers/p0088.json) uses core 2.17.14
and all three original collection versions. Its community.general 14.1.0
declares a minimum core of 2.19. Loading `pamd` with a warning and parsing
a probe are preliminary observations. This configuration is unsupported.

Record the expected state of each host from the deployment requirements
before comparing implementations. Run the unchanged original first.
Inspect all actions, verify the expected postconditions after apply and
repeat and retain the full log. Do not repair the project or substitute a
dependency to obtain a successful run. If it fails, keep it in the sample
without credit. For a measured trace whose controller has `unsupported`,
include a `validation` object with these fields.

- `original` must be true. Verify the source revision and unchanged files.
- `dependencies` contains the observed names and SHA-256 values, matching
  the reviewed pin. Include the controller image.
- `warnings` lists the warnings observed, possibly none. `log` gives the
  SHA-256 of the full original execution log.
- `checks` describes the independent result checks. `expected` maps every
  host to the SHA-256 of its expected final state. A successful exit with
  missing effects or two implementations making the same mistake fails.

The report labels a passing case `unsupported but empirically validated`.
It confers no official support on that combination. Review the underlying
logs, checks and expected states alongside the machine-readable evidence.

### Source compatibility on the current controller

`python3 -B tests/deployments/check.py --current` reports a separate
survey from [current.json](../tests/deployments/current.json). The first
snapshot on ansible-core 2.22.1 covers the same 80 entries. The original
p0445 completed all three phases. The original p0034 failed its first
preview. The p0070 run used the approved synthetic SSH data and is shown
separately. The other 77 are untested. This is a partial survey. Neither
the number of successes nor a syntax check gives a migration score.

For each observation, record the same source identity, the current core,
the status and supporting evidence. Record the exit codes of preview,
apply and repeat in order, stopping at the first failure. `passed`
requires three successful phases on the original project. `failed`
records a failed phase. `blocked` records a known prerequisite that
prevents the first phase. `substituted` records a completed run with
reviewed test data in place of project data. Omit untested projects.
When updating the current version, start a new survey and preserve the
previous snapshot in Git history. Do not copy observations across versions.

## Evidence

Review every entry and dependency before running it. Use disposable, isolated
Linux machines with synthetic inventories and test data. Never run downloaded
tasks on the operator's machine or with real credentials. The checker reads
local evidence only. CI does not download or execute the public projects.

1. Pin all dependencies, decide on the intended end state and enumerate the
   actual inventory before measuring a case. Keep the playbook, conditions,
   host groups and rollout order intact. Record missing prerequisites,
   unsupported work and differences in scope. Review all conversion notes.
2. Start the three paths from identical snapshots. Record the preview,
   apply and repeated apply on each host. Compare files and metadata,
   packages, service state, notifications, ordering and other observable
   effects of the deployment. Normalize only irrelevant differences such
   as sandbox paths. Preserve evidence of changes across hosts.
3. Save a sanitized observation in `tests/deployments/traces/<id>.json`.
   Keep the capture method and original logs available for independent
   review. A digest binds the reviewed observations. It cannot prove
   that a collector captured every effect or that a gap is rare.

Every observation, including a failure, has the manifest's `id`,
`revision` and `blob`, a `status` and a `controller` object with the
exact `core`, `pin` and, if present, `unsupported` listed by `--references`
for that entry.
A successful observation has status `measured`, the complete
`hosts` list, empty `unresolved` and `omitted` lists and three maps named
`ansible`, `direct` and `converted`. Each map has exactly those hosts.
Each host has a `preview`, `apply` and `repeat` array. The four entries are
the SHA-256 of the state before and after the invocation, the SHA-256 of
its ordered change log and the integer exit code. Use lowercase hexadecimal
digests and an empty byte string for an empty change log.

Preview must leave state intact. Apply must make a change on at least one
host. Repeat must leave the result intact. It normally reports no changes.
Every invocation must succeed. Compare each Runcil path with Ansible on
every host and in every phase. A different preview fails even when both
applies agree.
Manual translation, omissions, skipped measurements, missing hosts and
missing observations block release. A failed ordinary deployment cannot be
classified as an edge case to reach the threshold.

Sometimes Ansible cannot predict a change that depends on a command it
skips in check mode. Document the reason separately for each affected host
in `tests/deployments/forecasts/<id>.json`. List its reference actions in
order for `preview` and `apply`, with one name per change. Hash the UTF-8
names with an LF after each name. Both logs must match the reviewed lists.
Add a synthetic Ansible reproducer in `forecasts/<id>.yml` and test it in
`tests/deployments/test_forecasts.py`. CI runs the reproducer separately
from scoring. Synthetic runs never supply deployment evidence.

For example, [p0445](../tests/deployments/forecasts/p0445.json) queries
residual package configurations with a command. Ansible skips the command
during preview. An empty result leaves the purge out of the forecast.
Apply finds a residual configuration and also purges it. The expected
change counts for this initial state are two, three and zero. The
[reproducer](../tests/deployments/forecasts/p0445.yml) uses temporary files
to exercise that condition without changing any packages.

Ansible may report work on every run even when the final state stays
identical. For example, an installer may download a temporary archive,
remove it and read the installed version again. Keep the final state check
for every host. To accept reported work on repeat, add a separate review
in `tests/deployments/forecasts/<id>.repeat.json`. Its keys must be exactly
the hosts reporting changes on repeat. For each host give a `reason` and
the complete ordered `apply` and `repeat` lists, including duplicate actions.
Use the same log encoding as for a forecast. A missing, extra or reordered
action on any path fails the comparison, even if all files match.

Supply a reproducer in `forecasts/<id>.repeat.yml` and a
`test_repeat_<id>` in `test_forecasts.py` that runs Ansible twice and
checks the actions and final state. A forecast review alone cannot approve
a repeat. The [example](../tests/deployments/forecasts/examples/stable.yml)
and [its action lists](../tests/deployments/forecasts/examples/stable.json)
exercise this rule without approving any project.

For a reviewed edge case use status `edge`, the observed `failure`, a stable
`blocker` name, its tracking `issue` number and `priority`. Repeated causes
or issue numbers block acceptance. The target is at least 95% overall and
in **each** group, at least 19 of 20 per group and 76 of 80 total. Split
the residual by largest remainder with ties in this order.

| Priority | Share of gaps |
| --- | ---: |
| `plan` (committed work) | 70% |
| `stretch` | 20% |
| `nice` (nice to have) | 5% |
| `ideal` (unattainable ideal) | 5% |

With four gaps this yields three committed and one stretch. With 20 it
yields 14, four, one and one. Run `python3 -B tests/deployments/check.py
--allocate 20` to see the allocation for a given count.

### Reproduce the pinned upgrade

For **p0445** the [capture command](../tests/deployments/capture_upgrade.py)
runs the unchanged playbook from the manifest on a synthetic server. The
Ansible target and the four Runcil targets start in separate Debian 12
amd64 containers. Each uses the same local APT archive, with no network
and no mounted host directory. The programs use `sudo` inside the container.
The test packages have no scripts or executables.

Before running the command, inspect the pinned playbook and prepare these
inputs on a machine that can build Runcil programs for `linux/amd64`.

- Copy `playbooks/upgrade.yml` from the revision of
  `ReekenX/ansible-playbooks` listed in `projects.tsv`. No inventory or
  configuration from the public repository is needed.
- Have the image named by `IMAGE` in the capture command available in the
  chosen Docker context. Use the specified digest of `python:3.13-slim-bookworm`.
- Put the 22 Debian packages and nine Python wheels listed in
  [files.sha256](../tests/deployments/upgrade/files.sha256) in one directory.
  The Debian packages are the amd64 and all packages for Bookworm, including
  `apt-utils`, `python3-apt` and `sudo`. The wheels install `ansible-core`
  2.22.1 and its dependencies on CPython 3.13 for Linux amd64. Use the exact
  filenames and digests, including the versions of the dependencies.
- Use the CLI from the tree under review and its pinned kit and pack.
  Choose a new output directory outside the repository.

```sh
python3 -B tests/deployments/capture_upgrade.py \
    --context "$context" --cli "$cli" --playbook "$source/playbooks/upgrade.yml" \
    --packages "$packages" --out "$results"
```

The controller checks the playbook blob and package digests, converts the
playbook and builds the programs offline. The containers perform every
package operation. One installed tool has an upgrade. It keeps its required
dependency. An unused package and a residual kernel configuration need
purging. The fresh APT index satisfies the age check. The upgrade itself
requests an index update and ends before `autoclean`. A change to either
conversion note requires review.

The Runcil recap includes one successful read of facts before the named
tasks. This step has no title, so only the recap counts it in text mode.
Inspect `conversion.log`, the export, `ansible.log`, both pairs of logs
under `merged/` and `objects/`, and the build identifiers in `run.json`.
The state includes the installed package database, automatic package
marks, index contents, release and configuration files, their owners and
modes, and the reboot marker. Only two matching comparisons produce the
candidate `p0445.json`. Keep it with the original logs for review. The
command leaves the release report untouched. CI runs only the synthetic
tests of the reader.

### Reproduce the pinned SSH deployment

By default this capture uses the [author's controller](../tests/deployments/controllers/p0070.json).
At the selected revision, `Pipfile.lock` pins Ansible 4.2.0 and core
2.11.12 with Python 3.8. The comparison uses the final 3.8 patch.
`--current` selects the separate observation with core 2.22.1 and the
target's Python 3.14.11. Its `controller.pin` is null. It earns no credit
for the migration and keeps the data substitution visible in the survey.

The [SSH capture](../tests/deployments/capture_ssh.py) runs p0070 on
Alpine 3.25.1 amd64. Use the same CLI and toolchain requirements as for
the upgrade. Prepare the five files below at the paths shown, as regular
nonexecutable files in an otherwise empty directory. Use revision
`07a04d08ed6fb5ea6b51796f809581b58a82e48a` of `FOSSRIT/infrastructure`.

- `playbooks/discourse.yml`
- `roles/sshd/tasks/main.yml`
- `roles/sshd/handlers/main.yml`
- `roles/sshd/templates/authorized_keys`
- `roles/sshd/templates/sshd_config`

**Data substitution.** Leave out `roles/sshd/vars/main.yml`. Its sole
replacement is [synthetic.yml](../tests/deployments/ssh/synthetic.yml).
The two records keep the same structure, a home under `/home` and a public
key for each user. The allow list contains the two new names in order.
These keys were generated for the test. No corresponding private key is
needed or shipped. The collector records the original data blob identifier,
the replacement digest and the five unmodified Git blobs in `run.json`.
It rejects extra files, links and changes to the logic before conversion.

Use the Alpine image digest in the capture script. Put the 55 Alpine
packages in [files.sha256](../tests/deployments/ssh/files.sha256) in the
package directory. They come from the Alpine 3.25 x86_64 repositories.
For the author version include the ten named PyPI archives and the original
`Pipfile.lock` alongside these packages. Verify all hashes against the pin.
Make the Python image whose Linux amd64 digest is `python@linux/amd64`
available in the same Docker context. For `--current` use the three wheels
from `files.sha256` instead of the historical dependencies.

The [builder](../tests/deployments/ssh/prepare.sh) runs offline as an
unprivileged user in the pinned Python image. It checks every input
archive, unpacks the CLI and the bundled collections, and copies their
interpreter with its own loader and shared libraries. Only the Ansible
target receives this archive. Its interpreter runs both the controller and
local Ansible modules. The target keeps Alpine's system Python and libc.
The capture checks the reported Python and Ansible versions against the
selected mode. Give each run a new output directory.

```sh
python3 -B tests/deployments/capture_ssh.py \
    --context "$context" --cli "$cli" --project "$extract" \
    --packages "$packages" --out "$results"
```

Each path has one fresh target, `test_server` in the `discourse` group.
The SSH service runs inside it with no external network, port mapping or
host mount. All tasks run locally in the target. No one logs in with the
test keys. The parent directories are new and the destinations are regular
files. The three conversion notes about existing homes, intermediate
directories and symbolic links must stay accounted for.

Check the raw recap and events alongside `p0070.json`. Runcil must read
facts before starting the role. Each account also reads facts inside the
role. The review checks these reads separately. The Ansible recap
counts a loop once. Runcil reports the enclosing calls as well. The review
checks both sets of counts and the nested commands, then compares each
task item in order. Preview and application each have eight changes, two
accounts, two directories, two key files, one configuration and one restart.
Previewing the missing accounts can produce lookup warnings in Ansible.
Only the first application may replace the running process. Every snapshot
checks the account and group records, owners, modes, file contents, server
configuration and service status. Repeating the deployment makes no changes.
A trace from this command still needs review with the full selection.

## Verification

Stage all source, fixtures and observations before computing `--inputs`.
This stamp covers the Git index, including file modes, except for the
report itself. The report is `tests/deployments/evidence.json`. Its two
fields are `inputs` and `cases`. Each case has an `id` and the SHA-256
of the corresponding observation file as `log`.

```sh
python3 -B tests/deployments/test_check.py
python3 -B tests/deployments/check.py --inputs
python3 -B tests/deployments/check.py
python3 -B tests/deployments/check.py --require
```

The first command tests the decision on temporary data. Those results never
count toward acceptance. Without a report, the third command reports zero
verified deployments and the last one fails. A push of the `v0.1.0` tag
requires a complete passing report before building the release. A rehearsal
can test packaging independently.
