import { rate } from "./plain";
import { rate as other } from "./plain";
export { rate as shared } from "./plain";
export const table = { rate };
export function direct() {
  return rate(1);
}
export function mapped(all: number[]) {
  return all.map(rate);
}
export function renamed() {
  return other(2);
}
export function cast() {
  return (rate as (amount: number) => number)(3);
}
