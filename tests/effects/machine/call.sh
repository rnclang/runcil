#!/bin/sh
# Stands in for a command of a case. It adds the call to /effects/calls, and
# then runs the program of the case with its name, if there is one.
name=${0##*/}
{
    printf '%s' "$name"
    if [ $# -gt 0 ]; then printf ' %s' "$@"; fi
    printf '\0'
} >>/effects/calls
if [ -x "/effects/case/bin/$name" ]; then
    exec "/effects/case/bin/$name" "$@"
fi
