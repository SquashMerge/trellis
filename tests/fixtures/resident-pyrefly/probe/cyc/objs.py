CONFIG = {"name": "x", "size": 2}
POINT = {"x": 1}


class Holder:
    items = []

    def add(self, v):
        self.items.append(v)
        return self


import os

os.path.exists("x")
