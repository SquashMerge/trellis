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
