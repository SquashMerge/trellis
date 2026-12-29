import { Typed, typed } from "./typed";
export function called() {
  return typed();
}
export function made() {
  return new Typed(1);
}
