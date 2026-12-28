import { Crate } from "./crate_js";
import * as all from "./crate_js";
import { Box } from "missing";

export const made = () => new Crate(1);

export const dotted = () => new all.Crate(2);

export const commented = () => new /* a crate */ Crate(3);

export const unlinked = () => new Box(4);

export function target() {
  return new .target.Box(5);
}
