export interface Item {
  count: number;
}
export type Stock = Item[];
export enum Size {
  Small,
}
export class Box {
  count = 1;
}
export const LIMIT = 3;
export const priced = (item: Item) => item.count * LIMIT;
export class Shelf {
  private kept = 0;
  get depth(): number {
    return this.kept;
  }
  set depth(depth: number) {
    this.kept = depth;
  }
  *[Symbol.iterator]() {
    yield this.kept;
  }
  #own() {
    return this.kept;
  }
}
