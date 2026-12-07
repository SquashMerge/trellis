from pkg.models import Base


class Mine(Base):
    def run(self) -> str:
        return "mine"


Mine().stop()
