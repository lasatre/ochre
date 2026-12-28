o=
t() { if [ -z "$o" ] && [ -f "$1" ] && [ -x "$1" ]; then o=$1; fi; }
t "$(command -v ochre 2>/dev/null)"
t "$HOME/.local/bin/ochre"
n=
for f in "$HOME"/Applications/[Oo]chre "$HOME"/Applications/[Oo]chre*.AppImage "$HOME"/.local/bin/[Oo]chre*.AppImage; do
  if [ -f "$f" ] && [ -x "$f" ] && { [ -z "$n" ] || [ "$f" -nt "$n" ]; }; then n=$f; fi
done
t "$n"
e="${XDG_DATA_HOME:-$HOME/.local/share}/applications/codes.ochre.desktop.desktop"
if [ -f "$e" ]; then
  p=$(sed -n 's/^TryExec=//p' "$e" | head -n 1)
  case $p in */ochre-app) p=${p%-app} ;; esac
  t "$p"
fi
if [ -z "$o" ]; then echo ochre-ssh:none; exit 0; fi
"$o" over-ssh
exit 0
