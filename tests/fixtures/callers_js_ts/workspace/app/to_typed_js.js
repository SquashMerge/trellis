const { Typed, typed } = require("./typed");
function called() {
  return typed();
}
function made() {
  return new Typed(1);
}
module.exports = { called, made };
