#!/usr/bin/env python3
"""Edit steps for the resident Pyrefly harness (#1508), drawn from a corpus's own Python files.

Each step is one edit to one file, applied to the base tree and reverted afterwards, in the
harness's step format: `{"id", "kind", "replace": {path: [[old, new]]}, "expect": "delta"}`. The
edits are those the #1507 spike measured: a statement added to a function body, an early
`return` that changes an inferred return type, a defaulted parameter added, a return annotation
changed, a function's docstring replaced, and a module constant's type changed. `old` is a whole
line that occurs once in its file. The choice is seeded, so a corpus gives the same steps every
time.

The driver escalates a delta to a full emission, with the reason `everything affected`, when the
documents it re-solves cover every document (#1767). A step may then come back full: it carries
`"allowFull": "everything affected"` when every corpus file depends on the edited one, through
imports that resolve to corpus files, as the harness's search roots and module names resolve
them, or through parent packages.

usage: edits.py WORKTREE OUT.json COUNT [SEED]
"""
import ast
from pathlib import Path
import json
import random
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import python_plan  # noqa: E402

KINDS = ("body", "inferred-return", "signature-param", "signature-return", "docstring",
         "module-constant-type")


def candidates(root, path):
    """Every edit this file allows, by kind."""
    relative = str(path.relative_to(root))
    try:
        source = path.read_text()
        tree = ast.parse(source)
    except (SyntaxError, UnicodeDecodeError, ValueError):
        return {}
    lines = source.splitlines(keepends=True)
    found = {kind: [] for kind in KINDS}

    def unique(line):
        return line.strip() and source.count(line) == 1

    def step(kind, old, new, where):
        found[kind].append({"kind": kind, "replace": {relative: [[old, new]]}, "where": where})

    for node in ast.walk(tree):
        if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) or not node.body:
            continue
        if node.name.startswith("__") or any(
                isinstance(d, ast.Name) and d.id == "overload" for d in node.decorator_list):
            continue
        where = "{0}:{1}".format(relative, node.name)
        first = node.body[0]
        has_doc = (isinstance(first, ast.Expr) and isinstance(first.value, ast.Constant)
                   and isinstance(first.value.value, str))
        statement = node.body[1] if has_doc and len(node.body) > 1 else first
        if not (statement is first and has_doc):
            line = lines[statement.lineno - 1]
            indent = " " * statement.col_offset
            if unique(line) and line[:statement.col_offset].strip() == "":
                step("body", line, '{0}_trellis_probe = len("x")\n{1}'.format(indent, line), where)
                if node.returns is None:
                    step("inferred-return", line,
                         "{0}if len(__name__) > 999:\n{0}    return 0\n{1}".format(indent, line), where)
        if node.returns is not None and node.returns.lineno == node.returns.end_lineno:
            line = lines[node.returns.lineno - 1]
            segment = ast.get_source_segment(source, node.returns)
            if segment and unique(line) and line.count("-> " + segment) == 1:
                step("signature-return", line, line.replace("-> " + segment, "-> object"), where)
        arguments = node.args
        if (arguments.args and not arguments.posonlyargs and not arguments.vararg
                and not arguments.kwonlyargs and not arguments.kwarg):
            last = arguments.args[-1]
            end = arguments.defaults[-1] if arguments.defaults else (last.annotation or last)
            line = lines[end.end_lineno - 1]
            if unique(line) and last.lineno == end.end_lineno:
                encoded = line.encode()
                column = end.end_col_offset
                new = (encoded[:column] + b", _trellis_probe: int = 0" + encoded[column:]).decode()
                step("signature-param", line, new, where)
        if has_doc and first.lineno == first.end_lineno:
            line = lines[first.lineno - 1]
            if unique(line):
                step("docstring", line, '{0}"""Probe docstring."""\n'.format(" " * first.col_offset), where)
    for node in tree.body:
        if (isinstance(node, ast.Assign) and len(node.targets) == 1
                and isinstance(node.targets[0], ast.Name) and isinstance(node.value, ast.Constant)
                and node.lineno == node.end_lineno and not isinstance(node.value.value, bool)
                and isinstance(node.value.value, (int, str))):
            line = lines[node.lineno - 1]
            segment = ast.get_source_segment(source, node.value)
            if segment and unique(line) and line.count(segment) == 1:
                replaced = '"probe"' if isinstance(node.value.value, int) else "0"
                step("module-constant-type", line, line.replace(segment, replaced),
                     "{0}:{1}".format(relative, node.targets[0].id))
    return found


def dependents(root, paths):
    """Each file's transitive dependents: the files that import it or a submodule of it, or
    whose module lies in its package, directly or through other files. Absolute imports resolve
    against the search roots and module names the harness passes Pyrefly (`python_plan`), and
    relative ones from the package of the importing file's planned module; an import that
    resolves to no corpus file, or a relative one with no package to start from, adds no
    dependency."""
    relative = {path: str(path.relative_to(root)) for path in paths}
    files = set(relative.values())
    pyproject = root / "pyproject.toml"
    search, names = python_plan.plan(sorted(files),
                                     pyproject.read_bytes() if pyproject.is_file() else None)
    bases = ["" if entry == "." else entry for entry in search]

    def found(base, pieces):
        """The module's file under `base`, then its packages' `__init__.py` there; or none."""
        stem = "/".join([base] + pieces if base else pieces)
        module = next((f for f in (stem + ".py", stem + "/__init__.py") if f in files), None)
        if not pieces or module is None:
            return []
        packages = ("/".join(([base] if base else []) + pieces[:k] + ["__init__.py"])
                    for k in range(1, len(pieces)))
        return [module] + [package for package in packages if package in files]

    def absolute(dotted):
        pieces = dotted.split(".")
        return next((hit for hit in (found(base, pieces) for base in bases) if hit), [])

    roots = [entry for entry in search if entry != "."]
    by_name = {name: path for path, name in relative.items()}
    used_by = {path: set() for path in paths}
    for path, name in relative.items():
        # The planned module: its path under the root it resolves against, unless the plan
        # names it otherwise (then it has no package to import relatively from).
        root_dir = python_plan.python_root(roots, name)
        planned = python_plan.module_parts(roots, name) or []
        own = names.get(name)
        pieces = own.split(".") if own else planned
        if own and own != ".".join(planned):
            package = []
        else:
            package = planned if Path(name).name == "__init__.py" else planned[:-1]
        # A module loads its parent packages.
        uses = [hit for k in range(1, len(pieces)) for hit in absolute(".".join(pieces[:k]))]
        try:
            tree = ast.parse(path.read_text())
        except (SyntaxError, UnicodeDecodeError, ValueError):
            tree = ast.Module(body=[], type_ignores=[])
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                for alias in node.names:
                    uses += absolute(alias.name)
            elif isinstance(node, ast.ImportFrom) and not node.level:
                uses += absolute(node.module)
                for alias in node.names:
                    uses += absolute(node.module + "." + alias.name)
            elif isinstance(node, ast.ImportFrom):
                # Level N climbs N-1 packages; a top-level module, or a climb above the top
                # package, has nothing to import from.
                climb = node.level - 1
                if climb >= len(package):
                    continue
                target = package[:len(package) - climb] + (
                    node.module.split(".") if node.module else [])
                uses += found(root_dir, target)
                for alias in node.names:
                    uses += found(root_dir, target + [alias.name])
        for used in uses:
            if by_name[used] != path:
                used_by[by_name[used]].add(path)
    closure = {}
    for path in paths:
        seen, todo = {path}, [path]
        while todo:
            for user in used_by[todo.pop()] - seen:
                seen.add(user)
                todo.append(user)
        closure[path] = seen
    return closure


def generate(root, count, seed):
    root = Path(root)
    pool = {kind: [] for kind in KINDS}
    paths = sorted(root.rglob("*.py"))
    for path in paths:
        for kind, found in candidates(root, path).items():
            pool[kind].extend(found)
    affects_all = {str(path.relative_to(root)) for path, users in dependents(root, paths).items()
                   if len(users) == len(paths)}
    rng = random.Random(seed)
    steps, used = [], set()
    # Round-robin over the kinds, so every kind the corpus has is represented.
    while len(steps) < count and any(pool.values()):
        for kind in KINDS:
            choices = [s for s in pool[kind] if s["where"] not in used]
            if not choices or len(steps) >= count:
                continue
            chosen = rng.choice(choices)
            pool[kind].remove(chosen)
            used.add(chosen["where"])
            chosen["id"] = "{0}-{1}".format(len(steps) + 1, kind)
            chosen["expect"] = "delta"
            if set(chosen["replace"]) <= affects_all:
                chosen["allowFull"] = "everything affected"
            steps.append(chosen)
        pool = {kind: [s for s in found if s["where"] not in used] for kind, found in pool.items()}
    return steps


def main():
    root, out, count = sys.argv[1], sys.argv[2], int(sys.argv[3])
    seed = int(sys.argv[4]) if len(sys.argv) > 4 else 1508
    steps = generate(root, count, seed)
    Path(out).write_text(json.dumps(steps, indent=1) + "\n")
    print("{0} steps".format(len(steps)))


if __name__ == "__main__":
    main()
