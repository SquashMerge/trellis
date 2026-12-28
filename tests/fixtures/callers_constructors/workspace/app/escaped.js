class \u0058 {
  constructor() {}
}
class Escaped {
  constr\u0075ctor() {}
}
class Spaced {
  constructor() {}
}
exports.made = () => [new X(), new \u0058(), new Escaped(), new Spaced()];
exports.property = () => new Object.prototype.constr\u0075ctor();
