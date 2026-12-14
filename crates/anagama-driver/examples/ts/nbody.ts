export type Body = {x: number, y: number, z: number, vx: number, vy: number, vz: number};
export function step(b: Body, dt: number): Body {
  b.x = b.x + b.vx * dt;
  b.y = b.y + b.vy * dt;
  b.z = b.z + b.vz * dt;
  return b;
}
export function energy(b: Body): number { return b.x * b.x + b.y * b.y + b.z * b.z; }
console.log(energy(step({x: 1, y: 2, z: 3, vx: 0.5, vy: 0.25, vz: -1}, 2)));
