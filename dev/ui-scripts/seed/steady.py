"""steady.py <tree>: the tree without what only tells when it was taken.

An element on its way to a new place has a `target`, and rune adds a zero-width space to every
second announcement of a live region, so that a screen reader says the same words again. The fake
agent's shortest turns can be over before the window sees them run: then nothing announces their
end, and the thread's row, which did not move, keeps the pointer. On Linux both happen."""
import re
import sys

text = open(sys.argv[1], encoding="utf-8").read()
text = re.sub(r',\n +"target": \[[^\]]*\]', "", text)
# The animation clock lands a rounding error before or after a whole second.
text = re.sub(r'\n +"anim_t": [^\n]*', "", text)
# How long a turn has run, in the narrow runs' German.
text = re.sub(r"\bseit [0-9]+ s\b", "seit AMOUNT", text)
if sys.platform == "linux":
    text = re.sub(r'\n +"hover": N,', "", text)
    text = re.sub(r'\n +"name": "[^"\n]*",(?=\n +"role": "status",\n +"states": \[\n +"live-polite")', "", text)
sys.stdout.buffer.write(text.replace("\u200b", "").encode("utf-8"))
