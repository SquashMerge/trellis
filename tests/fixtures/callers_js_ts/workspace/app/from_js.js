const { BoxTs, nearTs, NearTs } = require("./near_ts");
const { farTs } = require("@acme/pkg/far_ts");
function linked() {
  return nearTs();
}
function made() {
  return new NearTs();
}
function method() {
  return new NearTs().goTs();
}
function unlinked() {
  return farTs();
}
function boxed() {
  return new BoxTs(1);
}
module.exports = { boxed, linked, made, method, unlinked };
