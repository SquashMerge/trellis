import { Twin, twin } from "./twin";
export function called() {
  return twin();
}
export function made() {
  return new Twin(1);
}
