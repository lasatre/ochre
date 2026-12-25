# What differs between Git Bash on Windows and Linux. The scripts in dev/ source this file.
if command -v cygpath >/dev/null; then
  exe_suffix=.exe
  winpath() { cygpath -w "$1"; }
  slashpath() { cygpath -m "$1"; }
  pid_exe() { powershell -NoProfile -Command "(Get-Process -Id ${1:-0} -ErrorAction SilentlyContinue).Path" 2>/dev/null | tr -d '\r'; }
  pid_rss() { powershell -NoProfile -Command "(Get-Process -Id ${1:-0} -ErrorAction SilentlyContinue).WorkingSet64" 2>/dev/null | tr -d '\r'; }
  # "<pid> <program>" of every process whose program lies under a folder.
  processes_in() { powershell -NoProfile -Command "Get-Process | Where-Object { \$_.Path -like '$(winpath "$1")\*' } | ForEach-Object { \"\$(\$_.Id) \$(\$_.Path)\" }"; }
  # Kills a process, only when it runs exactly this program, and returns once it is gone.
  kill_exe() {
    powershell -NoProfile -Command "\$p = Get-Process -Id ${1:-0} -ErrorAction SilentlyContinue
      if (\$p -and \$p.Path -eq '$(winpath "$2")') { \$p.Kill(); [void]\$p.WaitForExit(30000) }" >/dev/null 2>&1
  }
  platform_iso() { iso_path="$1:/mingw64/bin:/usr/bin:/c/Windows/system32:/c/Windows:/c/Windows/System32/WindowsPowerShell/v1.0"; iso_unset=(); }
  no_draw() { :; }
else
  exe_suffix=
  winpath() { printf '%s\n' "$1"; }
  slashpath() { printf '%s\n' "$1"; }
  pid_exe() { readlink "/proc/${1:-0}/exe" 2>/dev/null; }
  pid_rss() { awk '/^VmRSS/ { print $2 * 1024 }' "/proc/${1:-0}/status" 2>/dev/null; }
  processes_in() {
    local link path
    for link in /proc/[0-9]*/exe; do
      path="$(readlink "$link" 2>/dev/null)" || continue
      case "$path" in "$1"/*) link="${link#/proc/}"; echo "${link%/exe} $path" ;; esac
    done
  }
  kill_exe() {
    local tries=0 program
    program="$(readlink -f "$2")"
    [ -n "$program" ] && [ "$(pid_exe "$1")" = "$program" ] || return 0
    kill -9 "$1" 2>/dev/null
    # A dying process loses its program before it lets go of its files (the owner's lock): wait
    # until it is gone, or a zombie without threads that its parent has yet to notice.
    while [ -d "/proc/$1/task" ] && [ $tries -lt 300 ]; do
      grep -q '^State:.Z' "/proc/$1/status" 2>/dev/null && [ "$(ls "/proc/$1/task" 2>/dev/null | wc -l)" -le 1 ] && break
      sleep 0.1; tries=$((tries + 1))
    done
  }
  # /usr/bin holds this machine's editors and agents too, so PATH gets a folder of links to the
  # plain tools instead. The desktop's session (its screen, its message bus) stays out of reach.
  platform_iso() {
    local tools="$1/../tools" tool found
    mkdir -p "$tools" "$1/../iso/runtime" "$1/../iso/share"; chmod 700 "$1/../iso/runtime"
    for tool in bash sh env git python3 cat cp cut date dirname basename echo find grep head id kill ls mkdir mktemp mv ps pwd readlink rm sed sleep sort stat tail tee test timeout touch tr uname wc which; do
      found="$(command -v "/usr/bin/$tool" || command -v "/bin/$tool")" && ln -sf "$found" "$tools/$tool"
    done
    tools="$(cd "$tools" && pwd)"
    # The headless window still draws on this machine's Vulkan driver.
    ln -sfn /usr/share/vulkan "$1/../iso/share/vulkan"
    iso_path="$1:$tools"
    iso_unset=(-u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS
      XDG_RUNTIME_DIR="${tools%/tools}/iso/runtime" XDG_DATA_DIRS="${tools%/tools}/iso/share")
  }
  # For runs that only want trees: windows draw nothing (no-draw.c). Needs a C compiler and Vulkan's
  # headers (libvulkan-dev); without them the runs are the same, only slower.
  no_draw() {
    local layer="$1/../layer"
    mkdir -p "$layer"; layer="$(cd "$layer" && pwd)"
    cc -shared -fPIC -fvisibility=hidden -O1 -o "$layer/libno_draw.so" "$(dirname "${BASH_SOURCE[0]}")/no-draw.c" 2>/dev/null || return 0
    printf '{"file_format_version":"1.0.0","layer":{"name":"VK_LAYER_OCHRE_no_draw","type":"GLOBAL","library_path":"%s","api_version":"1.3.0","implementation_version":"1","description":"Drops every draw"}}' \
      "$layer/libno_draw.so" > "$layer/no_draw.json"
    iso_unset+=(VK_LAYER_PATH="$layer" VK_INSTANCE_LAYERS=VK_LAYER_OCHRE_no_draw)
  }
fi
# copy_programs <build folder> <folder>: the program and the stand-ins for everything it starts.
copy_programs() {
  local program
  for program in "$1/ochre$exe_suffix" "$1"/ochre-fake-*$exe_suffix; do
    # A debug build has hundreds of megabytes: a hard link where the disk allows one.
    case "$program" in *.d) ;; *) { [ -z "$exe_suffix" ] && ln -f "$program" "$2/" 2>/dev/null; } || cp "$program" "$2/" ;; esac
  done
}
# The PID a home's owner wrote down.
endpoint_pid() { grep -oE '"pid" *: *[0-9]+' "$1/endpoint.json" 2>/dev/null | grep -oE '[0-9]+'; }
