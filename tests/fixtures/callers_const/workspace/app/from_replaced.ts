import { direct, inList } from "./replaced";

export function called() {
  direct(); // unproven
  inList(); // unproven
}
