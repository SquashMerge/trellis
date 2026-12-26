import { flat, tag, Box } from "./rates";
export { flat as shared } from "./rates";
import * as rates from "./rates";

export type Rate = typeof flat;
export const table: { [name: string]: Rate } = { flat, other: rates.flat };

export function direct() {
  return flat(3);
}
export function mapped(xs: number[]) {
  return xs.map(flat);
}
export function asserted() {
  return flat!(4);
}
export function applied() {
  return flat.call(null, 5);
}
export function tagged() {
  return tag`x`;
}
export { flat };
export default flat;
import { flat as plain } from "./rates";
export function renamed() {
  return plain(6);
}
export function box() {
  return <Box on={flat} />;
}
export function typed(given: () => number) {
  return (given as unknown as typeof flat)(7);
}
export function named() {
  return flat.name.trim();
}
