"""steady.py <tree>: the tree without what only tells when it was taken.

An element on its way to a new place has a `target`, and rune adds a zero-width space to every
second announcement of a live region, so that a screen reader says the same words again."""
import re
import sys

text = open(sys.argv[1], encoding="utf-8").read()
text = re.sub(r',\n +"target": \[[^\]]*\]', "", text)
sys.stdout.buffer.write(text.replace("\u200b", "").encode("utf-8"))
