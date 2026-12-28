import byDefault, {
  arrow, typed, unnamed, listed, first, renamed, loose, old, named, wrapped, chosen, other,
  parens, cast, commented, taken, holder, Box, declared, Space,
} from "./lib";
import * as lib from "./lib";
import { arrowJs } from "./lib_js";

export function called() {
  arrow(); // proved
  arrow?.(); // proved
  typed(); // proved
  unnamed(); // proved
  listed(); // proved
  first(); // proved
  renamed(); // proved
  byDefault(); // proved
  loose(); // unproven
  old(); // unproven
  named(); // unproven
  wrapped(); // unproven
  chosen(); // unproven
  other(); // unproven
  parens(); // unproven
  cast(); // unproven
  commented(); // unproven
  taken(); // unproven
  holder.property(); // unproven
  Box.field(); // unproven
  declared(); // unproven
  Space.inside(); // unproven
  new unnamed(); // unproven
  lib.arrow(); // unproven
  arrowJs(); // proved
}
