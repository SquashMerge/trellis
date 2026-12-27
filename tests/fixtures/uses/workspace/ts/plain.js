import { half } from "./half.js";

export function direct() {
  return half(3);
}
export function mapped(xs) {
  return xs.map(half);
}
export const table = { half };
import { flat } from "./rates";
export function crossed() {
  return flat(7);
}
