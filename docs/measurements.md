# Sizes and link times of programs

The sample programs of
[design/runtime.md](https://github.com/rnclang/rnclang/blob/master/design/runtime.md),
section 10, are in [tests/samples](../tests/samples). `installer` is the
local installer, `network` adds `http.get` and `net.download`, `sessions`
adds `ssh` and `sudo`, and `full` has all of them.

`bash tests/sample-programs.sh runcil` builds them for `linux/amd64` in both
link modes without the build cache, and measures each run of `lld`. It fails
if a program is above its limit. CI does this for `installer` on every pull
request, and the workflow `Nightly` for all of them. The summary of that job
has the current numbers.

These are from 2026-12-23, on a runner of GitHub with Ubuntu 26.04 and x86-64
(`ubuntu-latest`), with the runtime 819c7f2:

| Program | Link mode | Bytes | Limit | Elapsed time of the link | Processor time |
| --- | --- | ---: | ---: | ---: | ---: |
| `message` | `merged` | 954,328 | 1,000,000 | 3.437 s | 3.44 s |
| `message` | `objects` | 956,664 | 1,000,000 | 0.026 s | 0.03 s |
| `installer` | `merged` | 1,374,424 | 1,500,000 | 4.403 s | 4.41 s |
| `installer` | `objects` | 1,378,552 | 1,500,000 | 0.204 s | 0.21 s |
| `network` | `merged` | 2,434,664 | 2,700,000 | 5.858 s | 5.86 s |
| `network` | `objects` | 2,429,592 | 2,700,000 | 0.213 s | 0.22 s |
| `sessions` | `merged` | 3,158,088 | 3,500,000 | 7.708 s | 7.71 s |
| `sessions` | `objects` | 3,167,480 | 3,500,000 | 0.215 s | 0.22 s |
| `full` | `merged` | 4,125,472 | 4,600,000 | 9.327 s | 9.33 s |
| `full` | `objects` | 4,127,288 | 4,600,000 | 0.215 s | 0.22 s |

A link as `merged` optimizes the runtime again with the scenario, on one
thread, so its time grows with the part of the runtime that the program
reaches. A link as `objects` only copies compiled code.
