type Class = new (...args: any[]) => object;
const mix = (base: Class): Class => base;

export const Held = class {
  constructor() {}
};
export const held = () => new Held();

export class Mixed extends mix(class {
  constructor() {}
}) {}
export const mixed = () => new Mixed();
