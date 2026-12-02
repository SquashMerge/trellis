import { B } from "./base";
import { f } from "./util";

export class A extends B {
  run(): number {
    return this.m() + f();
  }
}
