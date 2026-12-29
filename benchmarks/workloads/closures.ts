export function makeAdder(base: number): (x: number) => number {
  return (x: number) => x + base;
}
export function run(n: number): number {
  const f = makeAdder(7);
  let s: number = 0;
  for (let i: number = 0; i < n; i++) {
    s = (s + f(i)) % 1000000007;
  }
  return s;
}
console.log(run(1000000));
