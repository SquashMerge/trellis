const { BoxTs, nearTs } = require("./other_ts");
function elsewhere() {
  return nearTs();
}
function boxed() {
  return new BoxTs(1);
}
module.exports = { boxed, elsewhere };
