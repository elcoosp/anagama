export type Rec = {a: number, b: number, c: number};
export function handleOne(s: string, o: Rec): number { decodeInto(s, o); return o.a + o.b + o.c; }
let total: number = 0;
const scratch: Rec = {a: 0, b: 0, c: 0};
for (let i: number = 0; i < 100; i++) { total = total + handleOne("{\"a\":1,\"b\":2,\"c\":3}", scratch); }
console.log(total);
console.log(scratch.a);
