export type U = {kind: string, v: number} | {kind: string, w: number};
export function pick(u: U): number { if (u.kind === "a") { return u.v; } return u.w; }
console.log(pick({kind: "a", v: 11}));
console.log(pick({kind: "b", w: 22}));
