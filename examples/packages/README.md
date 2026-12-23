# A repository and its packages

[main.rcl](main.rcl) adds the Docker repository to an Ubuntu machine with
`apt.repository` of the standard package `std/apt`, and installs two
packages from it with `package`. The key of the repository is a
parameter:

```sh
runcil run main.rcl --key "$(cat docker.asc)"
```

The program holds only the modules that the scenario uses:
`std/apt/repository.rcl` with the module `std/apt/key.rcl` that it
imports, and `package` of the prelude with `facts`.

[cases.yaml](cases.yaml) runs the scenario against scripted machines, in
the format of the run cases of the specification: once on a new machine,
and once on a machine where everything is in place. The test
`run_cases_of_the_examples` of `rcl-conformance` runs them in each kit
job of CI.
