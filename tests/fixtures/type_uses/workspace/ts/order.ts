import { Box, Item, LIMIT, priced, Shelf, Size, Stock } from "./stock";

export function sized(size: Size): Stock {
  return size === Size.Small ? [] : [{ count: LIMIT }];
}
export function boxed(box: Box): Item {
  return priced(box) ? new Box() : box;
}
export function deeper(shelf: Shelf): number {
  shelf.depth = 3;
  return shelf.depth;
}
