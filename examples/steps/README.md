# Steps, modules and handlers

[main.rcl](main.rcl) greets each name with the module
[greet.rcl](greet.rcl). The module runs in a repeated group. Each greeting
counts as a change and notifies the handler `announce`, which runs once
after the steps of the scenario.

```sh
runcil run main.rcl
# changed  Greet everyone
# changed  Greet everyone
# Greeted 2 people
# Success: 1 ok, 6 changed, 0 skipped, 0 failed in 0.0s
# ["Hello, Ada","Hello, Grace"]
```

CI runs it with `--events json` and compares the events with
[events.jsonl](events.jsonl) and standard output with
[output.json](output.json). The comparison drops the field `time` of
every event, the duration of `end` and the duration of every result.
