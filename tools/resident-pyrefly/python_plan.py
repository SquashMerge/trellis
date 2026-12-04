"""The batch row's Pyrefly module roots and module names (#1506), as Trellis's plan derives them
from the Python paths and the root `pyproject.toml`.

A port of `scip_raw::module_roots` (`python_source_roots`, `python_root`, `src_rooted`,
`ambiguous_module_name`) and `producer::settings::pyrefly_module_names`, so the harness checks
the driver and the CLI with the `--search-path` and `--module-names` arguments a batch run has.
The resident row itself gets them from that same plan (`resident_use::pyrefly_check_args`).
"""
import hashlib
import tomllib


def python_identifier(part):
    return (bool(part) and part[0].isascii() and (part[0].isalpha() or part[0] == "_")
            and all(c.isascii() and (c.isalnum() or c == "_") for c in part))


def python_source_roots(data):
    """The literal source roots a root pyproject declares; a malformed one declares none."""
    try:
        table = tomllib.loads(data.decode())
    except (UnicodeDecodeError, tomllib.TOMLDecodeError):
        return set()

    def at(path):
        value = table.get(path[0])
        for key in path[1:]:
            value = value.get(key) if isinstance(value, dict) else None
        return value

    def strings(path):
        value = at(path)
        if isinstance(value, list):
            return [item for item in value if isinstance(item, str)]
        if isinstance(value, str) and path[-1] in ("", "module-root"):
            return [value]
        return []

    packages = at(["tool", "poetry", "packages"])
    poetry_from = ([item["from"] for item in packages
                    if isinstance(item, dict) and isinstance(item.get("from"), str)]
                   if isinstance(packages, list) else [])
    roots = set()
    for entries, parent in [
            (strings(["tool", "uv", "workspace", "members"]), False),
            (strings(["tool", "setuptools", "package-dir", ""]), False),
            (strings(["tool", "setuptools", "packages", "find", "where"]), False),
            (strings(["tool", "hatch", "build", "targets", "wheel", "packages"]), True),
            (poetry_from, False),
            (strings(["tool", "uv", "build-backend", "module-root"]), False)]:
        for entry in entries:
            entry = entry[2:] if entry.startswith("./") else entry
            entry = entry[:-1] if entry.endswith("/") else entry
            literal = all(segment not in ("", ".", "..") and not any(c in segment for c in "\\:*?[]{}!")
                          for segment in entry.split("/"))
            root = (entry.rsplit("/", 1)[0] if "/" in entry else None) if parent else entry
            if root is not None and literal:
                roots.add(root)
    return roots


def src_rooted(path):
    if not path.startswith("src/"):
        return False
    rest = path[4:]
    if "/" in rest:
        return python_identifier(rest.split("/", 1)[0])
    for suffix in (".py", ".pyi"):
        if rest.endswith(suffix):
            module = rest[:-len(suffix)]
            return module != "__init__" and python_identifier(module)
    return False


def python_root(roots, path):
    for root in roots:
        if path.startswith(root + "/"):
            return root
    return "src" if src_rooted(path) else ""


def ambiguous_module_name(path):
    return "trellis-ambiguous/" + hashlib.sha256(path.encode()).hexdigest()[:32]


def module_parts(roots, path):
    root = python_root(roots, path)
    relative = path[len(root) + 1:] if root else path
    for suffix in (".py", ".pyi"):
        if relative.endswith(suffix):
            parts = relative[:-len(suffix)].split("/")
            if parts[-1] == "__init__":
                parts.pop()
            return parts or None
    return None


def plan(paths, pyproject):
    """The `--search-path` roots, in order, and the `--module-names` map, for Python `paths`
    and the root `pyproject.toml`'s bytes (or None)."""
    declared = python_source_roots(pyproject) if pyproject is not None else set()
    roots = sorted({root for root in declared if any(p.startswith(root + "/") for p in paths)},
                   key=lambda root: (-len(root), root))
    search = list(roots)
    src = "src" not in roots and any(python_root(roots, p) == "src" for p in paths)
    if src:
        search.append("src")
    search.append(".")
    modules = {}
    for path in paths:
        parts = module_parts(roots, path)
        if parts is None:
            continue
        stem = path[:-4] if path.endswith(".pyi") else path[:-3]
        modules.setdefault(".".join(parts), {}).setdefault(stem, []).append(path)

    def below_src(path):
        return src and path.startswith("src/") and python_root(roots, path) == ""

    def importable(group):
        return all(python_identifier(part) for part in (module_parts(roots, group[0]) or []))

    names = {}
    for module in sorted(modules):
        stems = modules[module]
        if len(stems) > 1:
            kept = [stem for stem in sorted(stems) if importable(stems[stem])]
            for stem in sorted(stems):
                for path in stems[stem]:
                    if len(kept) != 1 or kept[0] != stem:
                        names[path] = ambiguous_module_name(path)
                    elif below_src(path):
                        names[path] = module
            continue
        group = next(iter(stems.values()))
        parts = module_parts(roots, group[0]) or []
        plain = all(part.isascii() and "." not in part for part in parts)
        below = below_src(group[0])
        for path in group:
            if below and not plain:
                names[path] = ambiguous_module_name(path)
            elif plain and (below or not all(python_identifier(part) for part in parts)):
                names[path] = module
    return search, names
