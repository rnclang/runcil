# A scenario as a library

**Experimental interface.** Version 0 can change in a later release.
A failed step gives the host a result. A runtime fault such as running
out of memory can end the host process. If the application must survive
such a fault, build a standalone program and run it in a separate process.

`runcil build --emit library` builds a scenario as a shared library. Another
program, the host, links or loads it and runs the scenario in its own process.
The host gives the arguments and the secrets, gets every event of the run in a
function of its own, and reads the result as JSON. It needs neither `runcil`
nor a process for the scenario.

The specification has the [whole interface](https://github.com/rnclang/rnclang/blob/master/spec/library.md)
and its rules.

## Build

```sh
runcil build --emit library site.rcl
```

On Linux this writes `libsite.so` and `site.h`, on macOS `libsite.dylib` and
`site.h`. `-o` chooses another file, and the header stands next to it.

The library has the name of its file without `lib` and the ending. The name is
a part of the one function that the library exports, here `site_library`. So it
has to be an identifier of C: for `deploy-web.rcl`, give a file such as
`-o libdeploy_web.so`. The build replaces a header that an earlier build wrote,
and no other file with its name.

| Target | Host |
|---|---|
| `linux/amd64`, `linux/arm64` | A program with glibc 2.34 or later, as on Debian 12, Ubuntu 22.04 and RHEL 9. With `--libc musl`, a program with musl, as on Alpine |
| `darwin/arm64`, `darwin/amd64` | A program for macOS 11 or later. The library has an ad-hoc signature |

A process has one C library, so a program with glibc cannot load a library for
musl. Every system builds for every target, as for programs.

## Run

This program in C runs a scenario with the parameter `name` and the secret
`token`, and prints its events and its result:

```c
#include <stdio.h>
#include <string.h>

#include "site.h"

static runcil_text text(const char *s) {
    runcil_text t = {s, strlen(s)};
    return t;
}

static void event(void *context, runcil_text line) {
    (void)context;
    printf("%.*s\n", (int)line.length, line.bytes);
}

int main(void) {
    const runcil_library *site = site_library();
    runcil_secret secrets[] = {{text("token"), text("s3cret")}};
    runcil_request request = {
        .arguments = text("{\"name\": \"Ann\"}"),
        .secrets = secrets,
        .secret_count = 1,
        .event = event,
    };
    runcil_run *run = site->create(&request);
    int status = site->perform(run);
    runcil_text result = site->result(run);
    printf("%.*s\n", (int)result.length, result.bytes);
    site->destroy(run);
    return status;
}
```

```sh
cc -o host host.c -L. -lsite -Wl,-rpath,'$ORIGIN'            # Linux
cc -o host host.c -L. -lsite -Wl,-rpath,@executable_path     # macOS
```

[tests/library/host.c](../tests/library/host.c) is a longer one, with options
and a run that is canceled.

- `perform` returns when the run has ended, with the exit status that a program
  would have. A host that does other work meanwhile calls it on a thread.
- `cancel` ends a run from another thread or from the function for the events.
- `options` takes the options of a program, each with its value in one text,
  such as `--limit=web02`.
- A host in C++ includes the header inside `extern "C" { }`.
- There are no wrappers for other languages yet. A language that can call
  functions of C can use the interface as it is.

## What to know before

- **A scenario is code.** It runs with the rights of the host. Load only a
  library that you trust.
- **A failed step is a result**, and the host goes on. A fault of the runtime
  itself, such as no memory, ends the process of the host. A service that must
  not end starts the scenario as a program.
- **The library writes no record of the run.** A host that wants one keeps the
  events.
- **The host waits only for processes that it started**, and does not ignore
  `SIGCHLD`. Otherwise the run cannot learn how its commands ended.
- `runcil licenses --target` prints the notices for a library too. For Linux
  they include those of musl, which a library for glibc does not hold.
