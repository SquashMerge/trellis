import { wrap } from "./wrap";
export const wrapped = wrap((amount: number) => amount);
export let changing = (amount: number) => amount;
export const prices = { tea: 3, milk: 2 };
export const { tea, milk } = prices;
export function around(all: number[]) {
  const local = (amount: number) => amount;
  return all.map(local);
}
