import os


def standalone(p: str) -> bool:
    return os.path.exists(p)
