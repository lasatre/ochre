// Screenshots of the comparison T3 dev server (localhost:5733) with Playwright's Chromium.
// usage: node t3shot.cjs <url-or-path> <out.png> [steps.json]
// steps: [{"click": "selector"}, {"press": "Control+f"}, {"type": "text"}, {"hover": "sel"},
//         {"wait": ms}, {"eval": "js"}]
const path = require("path");
const { chromium } = require(
  "../../../t3coderust/node_modules/.pnpm/playwright@1.64.1/node_modules/playwright",
);

(async () => {
  const [target, out, stepsFile] = process.argv.slice(2);
  const url = target.startsWith("http") ? target : `http://localhost:5733${target}`;
  const ctx = await chromium.launchPersistentContext(path.join(process.env.T3SHOT_PROFILE ?? path.join(require("os").tmpdir(), "t3shot-profile")), {
    headless: true,
    viewport: { width: 1300, height: 800 },
    deviceScaleFactor: 2,
    colorScheme: "dark",
  });
  const page = ctx.pages()[0] ?? (await ctx.newPage());
  await page.goto(url, { waitUntil: "domcontentloaded", timeout: 30000 }).catch((e) => console.error("goto", e.message));
  await page.waitForTimeout(1500);
  const steps = stepsFile ? JSON.parse(require("fs").readFileSync(stepsFile, "utf8")) : [];
  for (const s of steps) {
    if (s.click) await page.click(s.click, { button: s.button ?? "left", timeout: 10000 });
    if (s.hover) await page.hover(s.hover, { timeout: 10000 });
    if (s.press) await page.keyboard.press(s.press);
    if (s.type) await page.keyboard.type(s.type, { delay: 20 });
    if (s.wait) await page.waitForTimeout(s.wait);
    if (s.eval) console.log(JSON.stringify(await page.evaluate(s.eval)));
  }
  await page.waitForTimeout(500);
  await page.screenshot({ path: out });
  console.log("url", page.url());
  await ctx.close();
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
