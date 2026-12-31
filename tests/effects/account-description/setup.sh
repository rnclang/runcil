# Give the existing accounts different descriptions.
set -eu
useradd --create-home --uid 2141 --comment "Legacy queue" receiver
useradd --create-home --uid 2142 --comment "Relay service" relay
useradd --create-home --uid 2143 --comment "Retain, unchanged" runner
