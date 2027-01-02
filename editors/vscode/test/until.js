const assert = require("node:assert");

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Waits for something, and says how long it took. */
async function until(what, check, seconds = 40) {
    const begun = Date.now();
    for (;;) {
        const found = await check();
        if (found) {
            console.log(`${what}: ${((Date.now() - begun) / 1000).toFixed(2)} s`);
            return found;
        }
        assert(Date.now() - begun < seconds * 1000, `timed out: ${what}`);
        await sleep(20);
    }
}

module.exports = { sleep, until };
