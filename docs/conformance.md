# Conformance

The specification has test cases as data. `runcil` runs all of them on every
change. This page is for people who work on `runcil`.

[Packs and kits](../AGENTS.md#packs-and-kits) describes the parts that a build
needs. The suite needs a kit of this machine and two packs of the runtime for
it: the normal one, and the test pack for the `run` stage. Build the packs in a
checkout of the runtime next to this repository. On a Mac with an ARM64
processor, for example:

```sh
cd ../runtime
cargo xtask spec
cargo xtask pack --target aarch64-apple-darwin
cargo xtask pack --target aarch64-apple-darwin --variant test
```

Then run from the root of this repository:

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

Use those filters only with `-p rcl-conformance`. The test runner matches
substrings, so `--skip sources::` also skips source path tests in the
converter if applied to the workspace. CI runs the rest of the workspace
separately with `cargo test --workspace --exclude rcl-conformance --all-features`.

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
protocol.

The `test` stage runs `runcil test` in a fresh directory for each project.
It checks the exit status, empty stdout, all reported failures and the
first diagnostic for an invalid project.
The `doc` stage checks the complete JSON object in two checkout directories
and reverses the order of successful selections. It checks that generation
leaves the inputs unchanged and needs no toolchain.
A missing command counts as a failure even when a case expects status 2.

[Known failures](../conformance/expected-failures.txt) identify individual
cases by file and name, and the issue that makes each of them pass. New
failures, unexpected passes, removed cases and a line without an issue fail
the suite. Remove a line when its case passes. No case of `slice1.yaml` can be
listed.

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
without the file has nothing to compare. [Known failures of the corpus](../conformance/grammar-corpus-failures.txt)
name each input by its root and its source as a JSON string, with the same
rules as the other list.

## Release coverage

Every release rehearsal and tagged build runs the pinned suite on Linux
and macOS, each on amd64 and arm64. The stage harness uses the host pack
and kit from the full archive. For scripted operations it uses a test pack
built from the runtime revision in CI. A case is identified by its stage,
file and exact name. The release accepts no expected failures.

The release workflow uploads a separate JSON file for each stage on each
native host. The [aggregator](../tests/coverage/check.py) runs before the
workflow signs anything. It checks both source revisions, all four hosts
and each complete set of case names. A host must pass every applicable
case. The only other permitted result is `other-target` for a case that
names a different platform. A pass elsewhere cannot hide a local failure.
The total counts each case once across hosts.

To generate the reports locally, start in a checkout with the usual test
packs and kit. Run the following on each native machine at the same commit.

```sh
unset RUN RUNCIL_SPEC_DIR
cargo xtask spec check
RUNCIL_CASE_COMMIT=$(git rev-parse HEAD)
RUNCIL_CASE_REPORT=$(mktemp -d)
export RUNCIL_CASE_COMMIT RUNCIL_CASE_REPORT
cargo test --locked -p rcl-conformance --test stages -- --nocapture
```

Keep each result directory separately under `reports/`. Run
`python3 tests/coverage/check.py reports --commit "$(git rev-parse HEAD)"`
to verify the complete set. The checker uses only the standard library.
Run `python3 tests/coverage/test_check.py` for its negative controls.

[The original inventory](../conformance/coverage.json) freezes the 4,235
cases at specification commit `62353502255bd16e0ab370724d97e3e2418a8669`.
Its hashes cover the sorted identities of each stage, including the final
line feed. Its target map lists the platform-specific evaluations and runs.
Keep this file unchanged. A new case cannot replace a missing original.

After updating the specification, run the same inventory check as Linux CI.
It reads the pinned files with PyYAML. It checks every stage, case identity
and target against the original snapshot and the reviewed additions. It
needs no release kit, creates no host reports and gives no execution credit.

```sh
cargo xtask spec check
python3 tests/coverage/snapshot.py rnclang --check
```

If the inventory has changed, compare the pin with a checkout of the original
revision before updating the additions.

```sh
python3 tests/coverage/snapshot.py ../original | cmp - conformance/coverage.json
python3 tests/coverage/snapshot.py rnclang --baseline ../original > candidate.json
diff -u conformance/additions.json candidate.json
```

Review the differences against the specification before updating
[the additions](../conformance/additions.json). Each entry maps one new
identity to its host, or to `null` for all hosts. A rename, a deletion or
a change of target of an original case fails this comparison. The release
requires the original set and every addition and reports them separately.
Run the inventory check again after updating the list.
