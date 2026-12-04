"""Class hierarchy."""


class Base:
    def run(self) -> str:
        return "base"

    def stop(self) -> None:
        pass


class Child(Base):
    def run(self) -> str:
        return "child"
