"""Core module."""
from typing import Union

__all__ = ["make", "Thing", "Alias", "VALUE", "infer", "helper"]

VALUE = 1

Alias = list[int]


def make(x: int) -> int:
    """Make a number."""
    total = x + 1
    return total


class Thing:
    """A thing."""

    def method(self) -> str:
        return "thing"


def infer():
    return Thing()


def helper(v: Union[int, str]) -> str:
    return str(v)
