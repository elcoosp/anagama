'use strict';

Object.defineProperty(exports, '__esModule', { value: true });

// src/index.ts
function isThenable(value) {
  if (value === null || value === void 0) {
    return false;
  }
  if (typeof value !== "object" && typeof value !== "function") {
    return false;
  }
  try {
    return typeof value["then"] === "function";
  } catch {
    return false;
  }
}
var index_default = isThenable;

exports.default = index_default;
exports.isThenable = isThenable;
//# sourceMappingURL=index.cjs.map
//# sourceMappingURL=index.cjs.map