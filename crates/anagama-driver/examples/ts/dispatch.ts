export type A = {kind: string, x: number};
export type B = {kind: string, y: number};
export type S = A | B;
export function area(s: S): number { if (s.kind === "a") { return s.x * s.x; } return s.y * 3; }
console.log(area({kind: "a", x: 4}));
console.log(area({kind: "b", y: 5}));
