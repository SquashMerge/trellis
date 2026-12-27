const { own } = require("./own_ts");
function chained() {
  return own();
}
module.exports = { chained };
