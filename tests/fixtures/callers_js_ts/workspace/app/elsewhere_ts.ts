import { BoxJs, nearJs } from "./other_js";
export function elsewhere() {
  return nearJs();
}
export function boxed() {
  return new BoxJs(1);
}
