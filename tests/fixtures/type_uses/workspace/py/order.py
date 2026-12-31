from py.stock import LIMIT, Item


def one(item: Item) -> int:
    return item.count * LIMIT


def made() -> Item:
    return Item()
