class Crate {
  constructor(n) {
    this.n = n;
  }

  clone() {
    return new this.constructor(this.n);
  }

  commented() {
    return new /* of the subclass */ this.constructor(this.n);
  }
}

exports.Crate = Crate;
exports.first = new [new Crate(1)][0].constructor(1);
