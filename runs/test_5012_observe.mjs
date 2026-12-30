import assert from "node:assert/strict";
import { assertQuiet } from "./5012-observe.mjs";

let tick = 0;
const read = () => Number(process.env.WRONG_RECEIPT === "5012" && tick === 2);
await assertQuiet(read, () => { tick += 1; }, 3, () => tick);
assert.equal(tick, 3);
console.log("PASS #5012 remained quiet for the full measured window");
