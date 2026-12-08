"""Check the v1 schemas, examples and repository packs using only local schemas."""

import copy
import json
import sys
from pathlib import Path

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

HERE = Path(__file__).resolve().parent


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def read(path):
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)


def validators():
    schemas = {
        name: read(HERE / f"{name}.schema.json")
        for name in ("common", "rules", "knowledge")
    }
    registry = Registry()
    for schema in schemas.values():
        Draft202012Validator.check_schema(schema)
        registry = registry.with_resource(schema["$id"], Resource.from_contents(schema))
    return {
        kind: Draft202012Validator(schemas[kind], registry=registry)
        for kind in ("rules", "knowledge")
    }


def validate(pack, validator):
    validator.validate(pack)
    for rule_id, rule in pack.get("rules", {}).items():
        if not rule["examples"]["fail"] < rule["minimumNm"] <= rule["examples"]["pass"]:
            raise ValueError(f"{rule_id}: pass/fail fixtures contradict minimumNm")


def check_examples(checks):
    from jsonschema.exceptions import ValidationError

    rules = read(HERE / "examples/rules.pack.json")
    knowledge = read(HERE / "examples/knowledge.pack.json")
    validate(rules, checks["rules"])
    validate(knowledge, checks["knowledge"])
    for part in ("LM2596S-5.0/NOPB", "MAX3232ECPE+", "LT1117CST-3.3#PBF"):
        part_example = copy.deepcopy(knowledge)
        part_example["entries"]["FIXTURE-K01"]["scope"]["part"] = part
        validate(part_example, checks["knowledge"])
    rule = ("rules", "FIXTURE-G01")
    entry = ("entries", "FIXTURE-K01")
    invalid = [
        (rules, ("formatVersion",), 2),
        (rules, ("version",), "01.0.0"),
        (rules, (*rule, "check"), "unregistered"),
        (rules, (*rule, "appliesWhen"), None),
        (rules, (*rule, "minimumNm"), -1),
        (rules, (*rule, "minimumNm"), True),
        (rules, (*rule, "examples"), {"pass": 99, "fail": 80}),
        (rules, (*rule, "sources"), []),
        (rules, (*rule, "sources", 0, "kind"), "datasheet"),
        (rules, (*rule, "sources", 0, "kind"), "inference"),
        (knowledge, (*entry, "license"), " "),
        (knowledge, (*entry, "scope", "part"), " "),
        (knowledge, (*entry, "sources", 0, "revision"), ""),
        (knowledge, (*entry, "sharingRights"), "unknown"),
        (knowledge, (*entry, "status"), "verified"),
        (knowledge, (*entry, "script"), "test"),
    ]
    for original, path, value in invalid:
        pack = copy.deepcopy(original)
        node = pack
        for key in path[:-1]:
            node = node[key]
        node[path[-1]] = value
        try:
            validate(pack, checks[original["kind"]])
        except (ValueError, ValidationError):
            continue
        raise AssertionError(f"invalid fixture accepted: {path}")
    print(
        f"2 valid examples, 3 part number variants and {len(invalid)} invalid variants checked"
    )


def main():
    checks = validators()
    check_examples(checks)
    # CI passes the checkout's packs/ directory explicitly.
    root = Path(sys.argv[1])
    if not root.exists():
        print(f"No content directory at {root}")
        return
    count = 0
    for path in sorted(root.rglob("*.pack.json")):
        try:
            pack = read(path)
            kind = pack["kind"]
            validate(pack, checks[kind])
        except Exception as exc:
            raise ValueError(f"{path}: {exc}") from exc
        count += 1
    print(f"{count} repository packs validated")


if __name__ == "__main__":
    main()
