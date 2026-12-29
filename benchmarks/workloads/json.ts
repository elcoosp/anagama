type Payload = { a: number, b: number[], c: string, d: { x: number, y: number } };
export function roundtrip(s: string): number {
  const o = JSON.parse(s) as Payload;
  const r = JSON.stringify(o);
  return r.length + o.a + o.d.x;
}
const payload = '{"a":1,"b":[1,2,3,4,5],"c":"hello","d":{"x":10,"y":20}}';
let total = 0;
for (let i = 0; i < 50000; i++) {
  total = (total + roundtrip(payload)) % 1000000007;
}
console.log(total);
