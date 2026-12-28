import { Ambient, ambient, Commented, Space } from "./ambient";
export function called() {
  return ambient();
}
export function made() {
  return new Ambient(1);
}
export function others() {
  return [new Commented(), new Space.Nested(), new Everywhere()];
}
