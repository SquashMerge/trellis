export class Box {
  constructor(public n: number) {}

  clone(): Box {
    return new this.constructor(this.n);
  }

  commented(): Box {
    return new /* of the subclass */ this.constructor(this.n);
  }
}

export class Factory {
  Box(): number {
    return 1;
  }
}

export class Many {
  constructor();
  constructor(n: number);
  constructor(n?: number) {}
}

export const boxes = [new Box(1)];
export const first = new boxes[0].constructor(1);
export const plain = new Factory().Box();
export const many = [new Many(), new Many(1)];
