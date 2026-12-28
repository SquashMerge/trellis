import { BoxTs, nearTs } from "./near_ts";
export function own() {
  return nearTs();
}
export class SubTs extends BoxTs {}
export function boxed() {
  return new BoxTs(1);
}
export function subbed() {
  return new SubTs(1);
}
