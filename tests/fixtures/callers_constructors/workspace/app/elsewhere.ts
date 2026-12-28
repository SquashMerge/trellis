import { Box as Base } from "./box_ts";
import { Box as Typed } from "./typed";

namespace same {
  export class Box {
    constructor() {}
  }
}
export const other = () => new same.Box();

namespace sub {
  export class Box extends Base {}
}
export const inherited = () => new sub.Box(1);

const typed = { Box: Typed };
export const declared = () => new typed.Box();
