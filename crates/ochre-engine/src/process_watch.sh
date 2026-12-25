# Ends what a dead Ochre left behind. Its stdin is a pipe that only Ochre holds, so it ends when
# Ochre does, however that happens. $1 is the mark in the environment of the processes Ochre
# started. Their children count too, marked or not: an agent may start one with a clean
# environment.
trap '' HUP INT QUIT TERM PIPE
mark=$1
while read -r _; do :; done

# Sets `line` to "<parent> <start>" of process $1.
look() {
  { read -r line < "/proc/$1/stat"; } 2>/dev/null || return 1
  set -- ${line##*) }
  [ "$1" != Z ] && [ -n "${20}" ] && line="$2 ${20}"
}

# Sets `found` to " <pid>:<start> ..." of all of them.
find_all() {
  found=" "
  pids=" "
  for file in $(grep -lszxF -- "$mark" /proc/[0-9]*/environ); do
    pid=${file#/proc/}
    pid=${pid%/environ}
    look "$pid" || continue
    pids="$pids$pid "
    found="$found$pid:${line#* } "
  done
  [ "$pids" = " " ] && return
  more=1
  while [ -n "$more" ]; do
    more=
    for dir in /proc/[0-9]*; do
      pid=${dir#/proc/}
      case $pids in *" $pid "*) continue ;; esac
      look "$pid" || continue
      case $pids in *" ${line% *} "*)
        pids="$pids$pid "
        found="$found$pid:${line#* } "
        more=1
        ;;
      esac
    done
  done
}

# Sends $1 to those of $2 that still are who they were; true when there was one.
send() {
  sent=1
  for one in $2; do
    pid=${one%:*}
    look "$pid" && [ "${line#* }" = "${one#*:}" ] && kill "-$1" "$pid" 2>/dev/null && sent=0
  done
  return $sent
}

find_all
all=$found
send TERM "$all" || exit 0
tries=0
while [ $tries -lt 20 ] && send 0 "$all"; do
  sleep 0.1
  tries=$((tries + 1))
done
tries=0
while [ $tries -lt 5 ]; do
  find_all
  all="$all$found"
  send KILL "$all" || exit 0
  sleep 0.1
  tries=$((tries + 1))
done
