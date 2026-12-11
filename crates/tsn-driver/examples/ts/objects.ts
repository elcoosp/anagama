export type P = {x: number, y: number};
export function dist2(p: P, q: P): number { const dx: number = p.x - q.x; const dy: number = p.y - q.y; return dx * dx + dy * dy; }
console.log(dist2({x: 3, y: 4}, {x: 0, y: 0}));
