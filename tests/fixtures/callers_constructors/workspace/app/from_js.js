const { Box } = require("./box_ts");
const all = require("./box_ts");

exports.made = () => new Box(1);

exports.dotted = () => new all.Box(2);

exports.commented = () => new /* a box */ Box(3);

exports.called = () => Box(4);

exports.newest = (newest) => newest.Box(5);
