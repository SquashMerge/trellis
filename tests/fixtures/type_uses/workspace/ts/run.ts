import { Mode } from "./mode";

export function run(mode: Mode): number {
  return Mode[mode];
}
