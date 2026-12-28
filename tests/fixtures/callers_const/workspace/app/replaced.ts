export const direct = () => 1;
const listed = () => 1;
export { listed as inList };
// Code can write to exports.direct.

export function own() {
  direct(); // unproven
  listed(); // proved
}
