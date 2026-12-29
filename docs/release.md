# How to make a release

A release of `runcil` needs four things in this order: the packs of the
runtime, the kits of the Rust release, a `toolchain.lock` that names both by
their digests, and then the tag of `runcil`. Workflows build and publish the
files. Pushing a tag is the only step that publishes, and only an owner does
it.

| Step | Where | What | Publishes |
|---|---|---|---|
| 1 | rnclang/runtime, rnclang/runcil | The version of the runtime, the pin of `runcil`, then the tag `v<version>` in the runtime | The six packs |
| 2 | rnclang/runcil | The tag `kit-<rust version>` | The four kits |
| 3 | rnclang/runcil | A pull request with `toolchain.lock` and the version | Nothing |
| 4 | rnclang/runcil | The tag `v<version>` | `runcil` for four systems |

Steps 1 and 2 do not depend on each other. A kit belongs to a Rust release,
so step 2 is done once for each release of Rust and skipped if
`gh release view kit-<rust version> --repo rnclang/runcil` finds it.

The commands below make release 0.1.0 with Rust 1.101.0. They run in
checkouts of the two repositories next to each other, `runcil/` and
`runtime/`, with the [GitHub CLI](https://cli.github.com/) signed in.

## Before the first tag

- Check the remaining work for [release 0.1](https://github.com/rnclang/runcil/issues/40).
  The [review of each area](https://github.com/rnclang/runcil/issues/361)
  is complete. Before the first tag, the owner must review the
  [decisions made without an answer](https://github.com/rnclang/rnclang/issues/333)
  and any changes they require. A change after the release can break scenarios.

  The label `milestone-7` marks the open issues in all three repositories:

  ```sh
  for repo in rnclang runtime runcil; do
    gh issue list --repo "rnclang/$repo" --label milestone-7
  done
  ```

- CI of `master` is green in both repositories.
- Get the owner's approval for each tag and the commit it will name.
  The owner canceled the proposed tag rules and immutable releases
  ([#469](https://github.com/rnclang/runcil/issues/469)). The 0.1 release
  remains planned. Leave both repositories' settings unchanged.

A tag also needs a complete [rehearsal](#rehearsals) on exactly its commit.
Each step below begins with it. A rehearsal of another commit does not count,
and neither does one with a canceled job or a job that still waits.

## Keep published tags and files intact

Treat every published tag and file as permanent.
The repositories do not enforce this policy. Moving a tag or replacing a file
can break existing installations. A lock records the digest of each pack
and kit, and a published CLI accepts only those bytes.

Before each tag, compare the commit in the successful rehearsal with the
one the owner approved. Check that the tag is unused. If it already exists,
stop and check the existing run and release before doing anything else.
After publication, compare the tag and the commit of the workflow run with
the approved commit. Keep the digests with the release record.

## Step 1: the packs

The tag is `v` and the `version` in `Cargo.toml` of the runtime, which a pack
reports as its own. The workflow refuses another tag. So a pull request in
rnclang/runtime first sets the version, in `Cargo.toml` and with
`cargo update --workspace` in `Cargo.lock`.

Then a pull request in rnclang/runcil moves the pin to the commit that this
merge made ([AGENTS.md](../AGENTS.md#rust-code)). The tag must go to exactly
the pinned commit, because the packs, `rcl-spec`, `rcl-value` and the files
that the tests of `rcl-llvm` hold belong to one commit.

Read the pinned commit, and compare the contract files of both repositories.
Step 3 refuses the packs if they differ:

```sh
cd runcil
git switch master && git pull
runtime=$(sed -n 's/^ *RUNTIME_REVISION: *//p' .github/workflows/ci.yml)
git -C ../runtime fetch origin
git -C ../runtime show "${runtime}:Cargo.toml" | grep '^version'
diff <(grep ' spec/contracts/' spec.lock) \
     <(git -C ../runtime show "${runtime}:spec.lock" | grep ' spec/contracts/')
```

It prints `version = "0.1.0"` and nothing else.

[Rehearse](#rehearsals) `pack.yml` of rnclang/runtime on `$runtime`. Then:

```sh
git -C ../runtime tag -a v0.1.0 -m "v0.1.0" "$runtime"
git -C ../runtime push origin v0.1.0
```

The workflow `Packs` builds the packs, tests them and creates the release. It
needs two macOS runners, which can take hours to start.

Check:

```sh
gh run list --repo rnclang/runtime --workflow pack.yml --branch v0.1.0
gh release view v0.1.0 --repo rnclang/runtime
```

The run is green, and the release has seven files: `SHA256SUMS`,
`pack-<os>-<arch>.tar.zst` for `linux` and `darwin`, `amd64` and `arm64`, and
`pack-linux-<arch>-gnu.tar.zst` for libraries.

## Step 2: the kits

The number is the `channel` of `rust-toolchain.toml`. Choose the commit and
[rehearse](#rehearsals) `kits.yml` of rnclang/runcil on it:

```sh
git fetch origin
commit=$(git rev-parse origin/master)
```

Then:

```sh
git tag -a kit-1.101.0 -m "kit-1.101.0" "$commit"
git push origin kit-1.101.0
```

Check:

```sh
gh run list --repo rnclang/runcil --workflow kits.yml --branch kit-1.101.0
gh release view kit-1.101.0 --repo rnclang/runcil
```

The run is green, and the release has five files: `SHA256SUMS` and
`kit-<host>.tar.zst` for the four hosts. It is not marked as the latest
release.

## Step 3: toolchain.lock and the version

```sh
git switch -c build/release-0.1.0 origin/master
cargo xtask lock --runtime v0.1.0 --kits kit-1.101.0
```

The command downloads six packs and four kits. It checks each archive
against `SHA256SUMS`. It refuses kits and packs with different versions
of LLVM and packs built from other contract files. If it refuses,
`toolchain.lock` stays as it was. The message says which part differs.

Set `version` in `Cargo.toml` to `0.1.0`, then let cargo update both lock
files:

```sh
cargo update --workspace
cargo update --workspace --manifest-path fuzz/Cargo.toml
```

The generated LLVM modules contain the CLI version. Update the fixtures
and then test them with updates off. Check the diff before committing.
For a version change from 0.0.0 to 0.1.0, only the embedded version
changes in these files.

```sh
unset RCL_UPDATE
RCL_UPDATE=1 cargo test --locked -p rcl-llvm --test llvm golden_modules -- --exact
cargo test --locked -p rcl-llvm --test llvm
git diff -- crates/rcl-llvm/tests/golden
cargo metadata --locked --format-version 1 --manifest-path fuzz/Cargo.toml >/dev/null
```

Check that `runcil` fetches the published parts, with a new cache and without
`RUNCIL_TOOLCHAIN`:

```sh
unset RUNCIL_TOOLCHAIN
RUNCIL_CACHE=$(mktemp -d) cargo run -p runcil -- run examples/hello.rcl
```

Open the pull request with the label `release`. It closes
[#67](https://github.com/rnclang/runcil/issues/67). The label starts the
workflow `Release`, which now takes the published parts. Merge when CI and
that run are green. The run finds errors before the merge. It does not
replace the rehearsal of step 4, because the merge makes a new commit.

## Step 4: runcil

Take the commit that the merge of step 3 made, and
[rehearse](#rehearsals) `release.yml` of rnclang/runcil on it:

```sh
git fetch origin
commit=$(gh pr view <number> --repo rnclang/runcil --json mergeCommit --jq .mergeCommit.oid)
```

Then:

```sh
git tag -a v0.1.0 -m "v0.1.0" "$commit"
git push origin v0.1.0
```

Check:

```sh
gh run list --repo rnclang/runcil --workflow release.yml --branch v0.1.0
gh release view v0.1.0 --repo rnclang/runcil
```

The run is green, and the release has ten files: for each of the four systems
the bare binary and the full archive, then `SHA256SUMS` and
`SHA256SUMS.sigstore.json`. Then follow [install.md](install.md) on a machine
that has never built `runcil`: download, verify the attestation and the
signature, install the full archive, and run the commands of "Verify the
installation" with the network off. In a second directory, take the bare
binary and run a scenario: it must fetch the kit and the pack.

No rehearsal can make a real attestation, so also see that the check refuses
the file under the name of another version. This must fail:

```sh
gh attestation verify runcil-0.1.0-linux-amd64.tar.zst --repo rnclang/runcil \
  --source-ref refs/tags/v0.1.1
```

`install-runcil.sh` builds the newest tag `v*` from now on. The workflow
`Installer` does it each night, and at once with:

```sh
gh workflow run installer.yml --repo rnclang/runcil
```

Close [#40](https://github.com/rnclang/runcil/issues/40) with the results.

## If something goes wrong

**The workflow fails before it creates the release.** Nothing is published.
If GitHub found no runner ("The job was not acquired by Runner"), or a runner
failed, start only the failed jobs again, in the repository of the run. The
jobs that passed keep their files:

```sh
gh run rerun <run> --failed --repo rnclang/runcil
```

**The tag names the wrong commit.** Stop and check the workflow and release
before taking any action. If nothing was published, ask the owner how to
handle the unused tag. Fix the cause in a pull request and repeat the
rehearsal on the corrected commit.

**The release is there and wrong.** Keep its tag and files intact. State
which release has the correction in the notes of the affected release.

| Affected release | Correction |
|---|---|
| Packs in rnclang/runtime | Use the next runtime version. Update the CLI pin, rehearse and publish the new packs, then repeat steps 3 and 4. |
| Kits in rnclang/runcil | The tag has only the Rust version. Agree on a new tag format with the owner and update `kits.yml` and `cargo xtask lock` before publishing a replacement under a new name. Repeat steps 3 and 4. |
| `runcil` | Fix the problem in a pull request, use the next version and repeat the release checks and rehearsal. |

A signature cannot be undone. The entry in the public log of Sigstore stays,
also when the release is removed. It holds the digest of `SHA256SUMS`, the
repository, the workflow, the commit and the tag. The attestation can be
deleted under Actions, Attestations of the repository.

## Rehearsals

A rehearsal does the work of a release and publishes nothing. Its files are
artifacts of its run for seven days.

| Workflow | Runs as a rehearsal | A rehearsal does not run |
|---|---|---|
| `Packs` of rnclang/runtime | On every pull request; `gh workflow run pack.yml --repo rnclang/runtime` | `Attach the packs to the release` |
| `Kits` | On a pull request that changes `xtask`, the Rust release or the workflow; `gh workflow run kits.yml --repo rnclang/runcil` | `Attach the kits to the release` |
| `Release` | On a pull request with the label `release`; `gh workflow run release.yml --repo rnclang/runcil` | `Sign and publish the release` |

A rehearsal by hand runs on a branch and not on a commit, and a pull request
runs on a merge that is not in `master`. So the rehearsal for a tag gets a
branch of its own on the commit of the tag. Such a branch starts nothing by
itself. For step 1:

```sh
git -C ../runtime push origin "${runtime}:refs/heads/rehearsal"
gh workflow run pack.yml --repo rnclang/runtime --ref rehearsal
gh run list --repo rnclang/runtime --workflow pack.yml --branch rehearsal \
  --json headSha,status,conclusion,url
```

For step 4, and for step 2 with `workflow=kits.yml`:

```sh
workflow=release.yml
git push origin "${commit}:refs/heads/rehearsal"
gh workflow run "$workflow" --repo rnclang/runcil --ref rehearsal
gh run list --repo rnclang/runcil --workflow "$workflow" --branch rehearsal \
  --json headSha,status,conclusion,url
```

The rehearsal is complete when the last command shows the commit with
`completed` and `success`. In the run, only the job that publishes is
skipped, and in `Release` also `Parts of a rehearsal` once `toolchain.lock`
names published parts. If GitHub canceled a job because it found no runner,
[start it again](#if-something-goes-wrong).

Then remove the branch, with `git -C ../runtime` in step 1:

```sh
git push --delete origin rehearsal
```

Before `toolchain.lock` names published parts, a rehearsal of `Release`
builds the packs and kits itself and locks them with
`cargo xtask lock --from`. This command checks the supplied archives in
a temporary cache. Each kit must agree with every pack on the LLVM
version. The contract files of each pack must match `spec.lock`. A local
build can use a subset of the targets. If a check fails, the previous
lock stays in place. A lock with local file addresses is for testing only.

## What the rehearsals of 0.1 showed

These ran on December 23, 2026, before the first tag.

- `Kits`: each kit was built twice with the same bytes, and five runs on five
  commits gave the same four digests. One of them was a
  [complete rehearsal](https://github.com/rnclang/runcil/actions/runs/51334471084)
  on a branch `rehearsal`, as described above. The archives have 32 to 53 MB.
  A run takes about ten minutes of work and needs no macOS runner.
- `Packs`: a
  [complete rehearsal](https://github.com/rnclang/runtime/actions/runs/51351041066)
  on a commit of `master` built the four packs, passed their tests and wrote
  the digests. The archives have 10 to 12 MB. GitHub canceled the job for
  macOS on Intel because it found no runner, and `gh run rerun --failed`
  completed the run.
- `Release`: the
  [first complete run](https://github.com/rnclang/runcil/actions/runs/51303954748)
  built both forms for all four systems. On each system the full archive ran
  a scenario and built programs for four targets without Rust and without a
  network, and the bare binary fetched its kit and pack on the first run. The
  run then failed in the trial signature, because the installed cosign was
  older than one of its options
  ([#428](https://github.com/rnclang/runcil/issues/428)). After the fix, a
  [run on a pull request](https://github.com/rnclang/runcil/actions/runs/51352148670)
  was complete, with the signature and the digests of all eight files. A run
  on a commit of `master` has not been complete yet: its job for macOS on
  Apple silicon got no runner.
- The bare binaries have 9 to 11 MB, and the full archives 78 to 99 MB. The
  Linux binaries are static and start on Alpine.
- macOS runners decide how long a run takes. A job waited for one between ten
  minutes and several hours. Nothing is published while a job waits.
- Not run by any rehearsal: the signature with the identity of the workflow,
  the attestation, and `gh release create`.
- Not run yet: `Release` with published parts. The pull request of step 3 is
  its first run, because `toolchain.lock` names none before.
