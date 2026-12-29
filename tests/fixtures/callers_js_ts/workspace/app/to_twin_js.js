const { Twin, twin } = require("./twin.js");
function called() {
  return twin();
}
function made() {
  return new Twin(1);
}
module.exports = { called, made };
