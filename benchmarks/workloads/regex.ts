const re = /[0-9]+/g;
const s = "abc123 def456 ghi789";
let total = 0;
for (let i = 0; i < 50000; i++) {
  const r = s.replace(re, "#");
  total = (total + r.length) % 1000000007;
}
console.log(total);
