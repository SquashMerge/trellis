import { leaf } from "./leaf";

export const arrow = () => leaf();
export const typed: () => Promise<number> = async () => leaf();
export const unnamed = function () { return leaf(); };
const listed = () => 1;
const first = () => 1, second = () => 2;
export { listed, first, second as renamed };
export default listed;

const changeable = { value: arrow };
export let loose = () => 1;
export var old = () => 1;
export const named = function inner() { return 1; };
export const wrapped = Object.freeze(() => 1);
export const chosen = Math.random() > 0.5 ? () => 1 : () => 2;
export const other = arrow;
export const parens = (() => 1);
export const cast = (() => 1) as () => number;
export const commented = /* why */ () => 1;
export const { taken } = { taken: () => 1 };
export const holder = { property: () => 1 };
export class Box { static field = () => 1; }
export declare const declared: () => number;
export namespace Space {
  export const inside = () => 1;
  export function run() { return inside(); } // unproven
}

export function own() {
  const local = () => 1;
  local(); // unproven
  arrow(); // proved
  arrow?.(); // proved
  second(); // proved
  loose(); // unproven
  new (unnamed as any)(); // no measured call
  changeable.value(); // unproven
}

(function () {
  const hidden = () => 1;
  hidden(); // proved
})();

export const outer = () => {
  const deep = () => 1;
  return deep(); // unproven
};
