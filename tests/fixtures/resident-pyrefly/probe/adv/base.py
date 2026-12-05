"""Bases for adversarial probes."""
from dataclasses import dataclass

ROOT_CONST = 1


class Root:
    """Root docs."""

    size: int = 1
    """Size docs."""

    def ping(self) -> int:
        """Root ping docs."""
        return 0

    def pong(self) -> int:
        return 2


class Mid(Root):
    pass


def documented() -> int:
    """Original function docs."""
    return 1


def kwfunc(value: int) -> int:
    return value


@dataclass
class Point:
    x: int
    y: int = 0
