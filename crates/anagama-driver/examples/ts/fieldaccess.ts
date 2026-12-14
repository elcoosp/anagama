export type P = {x: number, y: number};
export function getx(p: P): number { return p.x; }
console.log(getx({x: 42, y: 1}));
