"""Read the pinned cases independently of the test harness (requires PyYAML)."""

import argparse
import hashlib
import json
from pathlib import Path

import yaml


def inventory(root):
    stages = {}
    targets = {}
    for file in sorted((root / "conformance").glob("*/*.yaml")):
        stage = file.parent.name
        data = yaml.load(file.read_bytes(), Loader=getattr(yaml, "CSafeLoader", yaml.SafeLoader))
        for case in data["cases"]:
            ident = f"{stage}/{file.name}\t{case['name']}"
            stage_set = stages.setdefault(stage, set())
            if ident in stage_set or "\n" in ident or ident.count("\t") != 1:
                raise ValueError(f"invalid or duplicate case {ident!r}")
            stage_set.add(ident)
            if stage in ("run", "evaluate") and "target" in case:
                target = case["target"]
                targets[ident] = f"{target['os']}/{target['arch']}"
    return stages, targets


def snapshot(stages, targets):
    return {
        "stages": {
            name: {
                "count": len(ids),
                "sha256": hashlib.sha256("".join(i + "\n" for i in sorted(ids)).encode()).hexdigest(),
            }
            for name, ids in stages.items()
        },
        "targets": targets,
    }


def additions(root, baseline):
    old, targets = inventory(baseline)
    fixed = Path(__file__).resolve().parents[2] / "conformance/coverage.json"
    if snapshot(old, targets) != json.loads(fixed.read_bytes()):
        raise ValueError("the baseline must match the original case inventory")
    new, current = inventory(root)
    if new.keys() != old.keys():
        raise ValueError("the set of stages changed")
    extra = {}
    for stage, names in old.items():
        for name in names:
            if name not in new[stage] or current.get(name) != targets.get(name):
                raise ValueError(f"baseline case missing or retargeted: {name!r}")
        for name in new[stage] - names:
            extra[name] = current.get(name)
    return extra


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("root", type=Path)
    mode = cli.add_mutually_exclusive_group()
    mode.add_argument("--baseline", type=Path)
    mode.add_argument("--check", action="store_true", help="compare the pin with both release inventories")
    args = cli.parse_args()
    if args.check:
        from check import requirements, verify_inventory

        try:
            required = requirements()
            verify_inventory(required, *inventory(args.root))
        except (OSError, ValueError, yaml.YAMLError) as error:
            cli.error(f"{error}. Check conformance/additions.json as described in docs/conformance.md")
        print(f"Inventory matches 4,235 original and {len(required['additions']):,} additional cases")
        raise SystemExit(0)
    result = additions(args.root, args.baseline) if args.baseline else snapshot(*inventory(args.root))
    print(json.dumps(result, indent=2, sort_keys=True))
