// Code could replace this file's `exports`.
export const late = (amount: number) => amount;
const kept = (amount: number) => amount;
export { kept };
export const own = [late, kept];
