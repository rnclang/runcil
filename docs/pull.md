# A machine that follows a repository

`runcil` runs a scenario when somebody starts it. This page shows how a Linux
machine does that by itself: a timer of systemd fetches a Git repository,
verifies the newest release, and runs its scenario. A change by hand on the
machine is repaired at the next tick.

This is a recipe with tools that exist: `git`, systemd and a shell script of
about 80 lines. It is not [Runcil Agent](https://github.com/rnclang/runcil-agent),
which is a design for a service without the [limits](#limits) below.

```mermaid
flowchart TD
    T["The timer, every 30 minutes"] --> F["git fetch the tags production/*"]
    F --> V{"A tag with a higher number and a trusted signature?"}
    V -->|"yes"| U["Unpack the files of the tag"]
    U --> R["runcil run"]
    V -->|"no"| D["runcil run --dry-run --exit-code"]
    D -->|"status 0"| E["End"]
    D -->|"status 4: work is left"| R
    R --> E
```

## What you need

- `runcil` with its [toolchain](build.md#the-toolchain) in `/usr/local/bin` or
  `/usr/bin` of the machine. The timer builds the scenario there.
- `git` 2.34 or newer, `ssh-keygen` of OpenSSH, and `tar`.
- A repository with an entry scenario, by default `site.rcl`. If the machines
  need different arguments, it also has an
  [inventory](run.md) with the name `hosts.yaml`.

## Install it

[examples/pull/install.rcl](../examples/pull/install.rcl) writes the script, the
trusted keys, the service and the timer. Copy it into a project of yours. Write
the arguments into a file, `pull.yaml`:

```yaml
repository: https://git.example.com/ops/site.git
host: web02
signers: |
  releases@example.com namespaces="git" ssh-ed25519 AAAAC3Nza...
```

```sh
sudo runcil run install.rcl --args-file pull.yaml
```

| Parameter | Meaning |
|---|---|
| `repository` | The address for `git fetch` |
| `signers` | The keys that may sign a release, one for each line. The form is that of `allowed_signers` in `man ssh-keygen` |
| `track` | The part of the tags before the number. The default is `production` |
| `entry` | The entry scenario. The default is `site.rcl` |
| `host` | The name of this machine in `hosts.yaml` of the repository. The scenario then gets the values that this host has there. Without it, it gets no arguments |
| `every` | The time between two runs, as systemd writes it. The default is `30min`. Up to 5 minutes come on top, so that machines do not ask at the same moment |

For many machines, [examples/pull/fleet.rcl](../examples/pull/fleet.rcl) does the
same over an inventory. Each host follows the repository under its own name:

```sh
runcil run --inventory hosts.yaml --become fleet.rcl --args-file fleet.yaml
```

**A private repository.** Put a key that can only read into `/etc/site-pull/key`
with the mode `0600`, and the host key of the server into
`/etc/site-pull/known_hosts`. The script uses them if the file `key` is there. An
unknown host key is refused.

## Release

A release is a signed tag with a number that grows:

```sh
git config gpg.format ssh
git config user.signingkey ~/.ssh/release_key.pub
git tag -s production/1 -m "The first release"
git push origin production/1
```

To go back, sign a new release on the old commit:

```sh
git tag -s production/8 -m "Back to 6" production/6^{commit}
```

The script takes the tag with the highest number that is good:

- The signature is from a key in `signers`.
- The name in the signed tag is the name of the tag. `git verify-tag` does not
  compare the two. Without this check, somebody who can write to the repository
  could offer the old release 3 again as 9.
- The number is higher than the last one. It has at most 9 digits and no zero
  at the beginning.

A tag that is not good is refused. If the repository does not answer, the script
works with the tags that it already has. In both cases the service ends as
failed, so that `systemctl --failed` shows it, but the machine is still
compared with its release and repaired.

**Who has a key of `signers` controls the machine as root.** If a job of CI signs,
this includes everybody who can change that job.

## Look at it

```sh
systemctl list-timers site-pull.timer
systemctl status site-pull.service
journalctl -u site-pull.service
cat /var/lib/site-pull/current
runcil history --last
```

Before you run a scenario by hand on the machine, stop the timer, and wait until
a run that is at work has ended:

```sh
systemctl stop site-pull.timer
while [ "$(systemctl is-active site-pull.service)" = activating ]; do sleep 1; done
```

Start the timer again after that.

## Limits

- **A dry run cannot see everything.** A process without `creates`, `removes` or
  a guard leaves work in every dry run, so it runs at every tick. `runcil lint`
  finds such a step (`unconditional-process`).
- **A failed run** is tried again at the next tick, also if it failed a hundred
  times. Handlers that were notified before the failure are not performed later.
  The [record](run.md) of the run names them.
- **Two runs at the same time.** The timer does not start a second run beside its
  own. It does not know about a run that a person started.
- **Rights.** Git, the compiler and the scenario all run as root. The key
  `secrets` of `runcil.yaml` in the repository can name a command, which runs as
  root too.
- **A restart.** A scenario must not restart the service `site-pull` or the
  machine: this ends its own run. Restarting the timer is fine.
- **A new machine** has no last number. Until its first release, somebody who can
  write to the repository can hide the new releases from it and show an old one.
- **Reports.** Nobody is told about a failure. Let your monitoring look at the
  state of the service.

## Remove it

```sh
systemctl disable --now site-pull.timer
systemctl stop site-pull.service
rm /etc/systemd/system/site-pull.service /etc/systemd/system/site-pull.timer
systemctl daemon-reload
rm -r /etc/site-pull /usr/local/lib/site-pull /var/lib/site-pull /var/cache/site-pull
```

The second command ends a run that is at work. What the scenarios made on the
machine stays.
