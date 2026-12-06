"""Extract the marked command blocks from a recipe page.

Every fenced block starts with one marker comment line:

    # example: NAME run=a
    # example: NAME run=b
    # example: NAME run=both
    # example: NAME not-run: REASON

A block that the proof runs may follow its marker with `# expect: WORD`
lines and one `# confirm: WORD` line. Each expected word or phrase must
appear in the command's output. A confirm word is typed at a terminal prompt, for commands
that ask the person at the keyboard to confirm. The remaining lines are the
command, run with `sh -e` on the named node.
"""

from dataclasses import dataclass
import re


NODES = {"a": ("alpha",), "b": ("beta",), "both": ("alpha", "beta")}
NAME = re.compile(r"[a-z][a-z0-9-]*")
MARKER = re.compile(r"# example: (\S+) (run=\S+|not-run: .*)")
DIRECTIVE = re.compile(r"# (expect|confirm): (\S.*)")
OPEN = re.compile(r"^( {0,3})(`{3,}|~{3,})(.*)$")


class RecipeError(ValueError):
    """The page does not follow the block marker rules."""


@dataclass(frozen=True)
class Block:
    name: str
    line: int
    nodes: tuple
    expect: tuple
    command: str
    reason: str = ""
    confirm: str = ""

    @property
    def runs(self):
        return bool(self.nodes)


def fenced(text):
    """Return (first line number, lines) for each fenced block in page order."""
    blocks = []
    fence = None
    for number, line in enumerate(text.splitlines(), 1):
        if fence is None:
            match = OPEN.match(line)
            if match:
                fence = (match[2], number, [])
            continue
        marker, start, lines = fence
        stripped = line.strip()
        if stripped.startswith(marker[0] * len(marker)) and set(stripped) == {marker[0]}:
            blocks.append((start, lines))
            fence = None
        else:
            lines.append(line)
    if fence is not None:
        raise RecipeError(f"line {fence[1]}: the fenced block is never closed")
    return blocks


def parse_block(start, lines):
    where = f"line {start}"
    if not lines:
        raise RecipeError(f"{where}: the block is empty and has no marker")
    match = MARKER.fullmatch(lines[0].rstrip())
    if not match:
        if lines[0].startswith("# example:"):
            raise RecipeError(f"{where}: unknown marker {lines[0]!r}")
        raise RecipeError(f"{where}: the block has no marker line")
    name, mode = match.groups()
    if not NAME.fullmatch(name):
        raise RecipeError(f"{where}: invalid block name {name!r}")
    if mode.startswith("not-run: "):
        reason = mode.removeprefix("not-run: ").strip()
        if not reason:
            raise RecipeError(f"{where}: {name} is not-run without a reason")
        return Block(name, start, (), (), "\n".join(lines[1:]).strip("\n"), reason)
    word = mode.removeprefix("run=")
    if word not in NODES:
        raise RecipeError(f"{where}: unknown marker word {word!r} in {name}")
    rest = lines[1:]
    expect = []
    confirm = []
    while rest and DIRECTIVE.fullmatch(rest[0].rstrip()):
        kind, given = DIRECTIVE.fullmatch(rest[0].rstrip()).groups()
        (expect if kind == "expect" else confirm).append(given)
        rest = rest[1:]
    if len(confirm) > 1 or any(len(answer.split()) != 1 for answer in confirm):
        raise RecipeError(f"{where}: {name} needs exactly one confirm word")
    command = "\n".join(rest).strip("\n")
    if not any(row.strip() and not row.lstrip().startswith("#") for row in rest):
        raise RecipeError(f"{where}: {name} has run={word} and no command")
    return Block(name, start, NODES[word], tuple(expect), command, confirm=confirm[0] if confirm else "")


def parse(text):
    """Return every block in page order, or raise RecipeError."""
    blocks = []
    seen = set()
    for start, lines in fenced(text):
        block = parse_block(start, lines)
        if block.name in seen:
            raise RecipeError(f"line {start}: duplicate block name {block.name!r}")
        seen.add(block.name)
        blocks.append(block)
    if not blocks:
        raise RecipeError("the page has no marked blocks")
    return blocks


def not_run(blocks):
    """Return (name, reason) for every block that is shown and never executed."""
    return [(block.name, block.reason) for block in blocks if not block.runs]


def load(path):
    return parse(path.read_text(encoding="utf-8"))
