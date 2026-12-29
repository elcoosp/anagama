export function parseSum(s: string): number {
  const o = JSON.parse(s) as { a: number, b: number, c: number, d: number };
  return o.a + o.b + o.c + o.d;
}
const payload = '{"a":1,"b":2,"c":3,"d":4}';
let total = 0;
for (let i = 0; i < 20000; i++) {
  total = (total + parseSum(payload)) % 1000000007;
}
console.log(total);
