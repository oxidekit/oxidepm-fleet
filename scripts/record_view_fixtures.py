"""Package synthetic View API responses into a local fixture directory."""

import json
import os
from pathlib import Path
import re
import sys

from jsonschema import Draft202012Validator
from referencing import Registry

ROOT = Path(__file__).resolve().parents[1]
LIMIT = 4 * 1024 * 1024
PRIVATE = re.compile(
    r"(?i)(?:oxidepm-key\.|(?:gh[pousr]_|github_pat_)[a-z0-9_]{20,}"
    r"|(?:sk-|xox[abprs]-)[a-z0-9_-]{20,}"
    r"|[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+)"
)


def read(path):
    with open(path, "rb") as file:
        data = file.read(LIMIT + 1)
    if len(data) > LIMIT:
        raise ValueError("fixture is too large")
    return data


def count(frame, name):
    value = frame[name]
    if type(value) is not int or not 0 <= value < 2**64:
        raise ValueError("invalid event counter")
    return value


def events(data):
    recorded = []
    for line in data.splitlines():
        event = json.loads(line)
        kind = event["type"]
        if kind == "hello" and not recorded and event["protocol"] == "oxidepm.v1":
            continue
        if kind == "event":
            record = {"type": kind, "seq": count(event, "seq")}
            if "dropped_before" in event:
                record["dropped_before"] = count(event, "dropped_before")
        elif kind == "lagged":
            record = {"type": kind, "missed": count(event, "missed")}
        else:
            raise ValueError("unexpected event frame")
        recorded.append(record)
        if len(recorded) == 20:
            return recorded
    raise ValueError("twenty event frames are required")


def record(snapshot, input_events, output):
    schema = json.loads((ROOT / "contract/schemas/lanes-document.schema.json").read_bytes())
    document = json.loads(read(snapshot))
    clean = json.dumps(document, indent=2, ensure_ascii=False)
    if PRIVATE.search(clean):
        raise ValueError("snapshot contains private data")
    Draft202012Validator(schema, registry=Registry()).validate(document)
    recorded = events(read(input_events))
    os.umask(0o077)
    output.mkdir(mode=0o700)
    (output / "snapshot.json").write_text(clean + "\n", encoding="utf-8")
    (output / "events.jsonl").write_text(
        "".join(json.dumps(frame) + "\n" for frame in recorded), encoding="utf-8"
    )


if __name__ == "__main__":
    from jsonschema import ValidationError

    try:
        record(*map(Path, sys.argv[1:]))
    except (OSError, ValueError, KeyError, TypeError, ValidationError):
        sys.exit("could not record synthetic view fixtures")
