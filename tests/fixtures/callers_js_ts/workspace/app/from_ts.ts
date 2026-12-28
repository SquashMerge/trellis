import { BoxJs, NearJs, nearJs } from "./near_js";
import { farJs } from "@acme/pkg/far_js";
export function linked() {
  return nearJs();
}
export function made() {
  return new NearJs();
}
export function method() {
  return new NearJs().goJs();
}
export function unlinked() {
  return farJs();
}
export function boxed() {
  return new BoxJs(1);
}
