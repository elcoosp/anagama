export function sum(n: number): number {
  let s: number = 0;
  for (let i: number = 1; i <= n; i++) {
    s = (s + i * 3) % 1000000007;
  }
  return s;
}
console.log(sum(2500000));
