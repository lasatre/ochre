// Writes crates/ochre-ui/assets/github-emoji.txt, one `emoji alias...` line each, from
// emojibase-data's GitHub shortcodes (MIT), the table T3 Code expands `:alias:` with.
//
//   node dev/emoji/generate.mjs <emojibase-data>/en/shortcodes/github.json
import { readFileSync, writeFileSync } from "node:fs";

// emojibase leaves U+FE0F off a single symbol that shows as text without it.
const textSymbol = /^\P{Emoji_Presentation}$/u;
const table = JSON.parse(readFileSync(process.argv[2], "utf8"));
const lines = Object.entries(table).map(([codes, aliases]) => {
  const symbol = String.fromCodePoint(...codes.split("-").map((hex) => Number.parseInt(hex, 16)));
  const emoji = textSymbol.test(symbol) ? `${symbol}\uFE0F` : symbol;
  return [emoji, ...[aliases].flat()].join(" ");
});
writeFileSync(new URL("../../crates/ochre-ui/assets/github-emoji.txt", import.meta.url), `${lines.join("\n")}\n`);
