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

export { index_default as default, isThenable };
//# sourceMappingURL=index.js.map
//# sourceMappingURL=index.js.map