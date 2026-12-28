class constructor {
  constructor() {}
}
exports.odd = () => new constructor();

class Still {
  static constructor() {
    return 1;
  }
}
exports.still = () => Still.constructor();

const object = {
  constructor() {
    return 1;
  },
};
exports.object = () => object.constructor();
