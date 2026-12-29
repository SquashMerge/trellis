const { BoxJs, nearJs } = require("./near_js");
function own() {
  return nearJs();
}
class SubJs extends BoxJs {}
function boxed() {
  return new BoxJs(1);
}
function subbed() {
  return new SubJs(1);
}
module.exports = { boxed, own, subbed, SubJs };
