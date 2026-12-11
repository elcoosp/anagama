export function sum(xs: number[]): number { let s: number = 0; for (let i: number = 0; i < xs.length; i++) { s = s + xs[i]; } return s; }
console.log(sum([1, 2, 3, 4, 5]));
