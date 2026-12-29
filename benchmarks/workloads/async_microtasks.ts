async function compute(n: number): Promise<number> {
  let s = 0;
  for (let i = 0; i < n; i++) {
    s = (s + await Promise.resolve(i)) % 1000000007;
  }
  return s;
}
compute(50000).then((v) => console.log(v));
