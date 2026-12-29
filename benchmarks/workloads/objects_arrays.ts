export type Box = { x: number, y: number };
export function run(n: number): number {
  const xs: number[] = [1, 2, 3, 4, 5, 6, 7, 8];
  const b: Box = { x: 0, y: 1 };
  let s: number = 0;
  for (let i: number = 0; i < n; i++) {
    const k = i % 8;
    b.x = (b.x + xs[k]) % 1000;
    b.y = (b.y + b.x) % 1000;
    s = (s + b.x + b.y + xs[k]) % 1000000007;
  }
  return s;
}
console.log(run(500000));
