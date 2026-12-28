const { Ambient, ambient, Commented, Space } = require("./ambient");
function called() {
  return ambient();
}
function made() {
  return new Ambient(1);
}
function others() {
  return [new Commented(), new Space.Nested(), new Everywhere()];
}
module.exports = { called, made, others };
