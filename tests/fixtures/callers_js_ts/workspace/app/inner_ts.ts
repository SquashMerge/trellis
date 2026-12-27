function mix<T>(base: T): T {
  return base;
}
export const Held = class {
  constructor(readonly size: number) {}
};
export class Mixed extends mix(
  class {
    constructor(readonly size: number) {}
  },
) {}
export class Both extends mix(
  class {
    constructor(readonly size: number) {}
  },
) {
  constructor() {
    super(1);
  }
}
export function held() {
  return new Held(1);
}
export function mixed() {
  return new Mixed(1);
}
export function both() {
  return new Both();
}
