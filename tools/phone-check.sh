#!/usr/bin/env bash
# Runs mesh-probe on this machine and on an Android phone over adb, with one new invite code,
# and keeps both outputs. Nothing is installed on the phone: the binary goes to
# /data/local/tmp and is removed at the end, with the identity it made there.
# Needs ADB (the path of adb), ANDROID_NDK_HOME and the Rust target aarch64-linux-android.
# The codes are made here, used once and never printed or written to a file. With --app the code is
# the one of the app's network, read from its settings folder, and not printed either.
set -euo pipefail

usage() {
    cat >&2 <<'EOF'
usage: tools/phone-check.sh <name> <hold-secs> [options]
  --phone-asks <model>     the phone asks for an answer of this model (`mesh-probe ask`) and
                       this machine answers (`mesh-probe answer`)
  --phone-answers <model>  the other way round
  --prompt "<text>"    what is asked (default: a short fixed one)
  --app <folder>       the app runs on this machine with this settings folder, and is the other
                       end; no probe is started here. It must have exactly one network, and be
                       running before this starts. Use a scratch network: its code is in the
                       argument lists of adb and of the phone's probe for as long as they run,
                       and unlike the codes made here it is good for longer
  --both "<opts>"      options of `mesh-probe` for both sides
  --pc "<opts>"        options for this machine only
  --phone "<opts>"     options for the phone only
  --other-code         the phone gets a code of its own (nobody should be found)
  --twice              run a second time with the same code and the same identities
  --first-secs <n>     how long the first of two runs lasts (default: <hold-secs>)
  --signal-phone <s>   first run only: stop the phone's probe with SIGINT after <s> seconds
Whoever answers does so for <hold-secs>; whoever asks looks for the model that long.
Output: target/phone-checks/<name>/ (pc.log, phone.log, result.txt; pc-2.log, phone-2.log
with --twice). <name> is letters, digits, '-' and '_'. The folder must not exist yet.
EOF
    exit 2
}

[ $# -ge 2 ] || usage
name=$1 hold=$2
shift 2
[[ $name =~ ^[A-Za-z0-9_-]+$ && $hold =~ ^[0-9]+$ ]] || usage
both="" pc="" phone="" other=0 twice=0 signal="" first=$hold
does=run model="" prompt="Say hello in one short sentence." app=""
while [ $# -gt 0 ]; do
    case "$1" in
        --phone-asks) does=ask model=${2:?} && shift 2 ;;
        --phone-answers) does=answer model=${2:?} && shift 2 ;;
        --prompt) prompt=${2:?} && shift 2 ;;
        --app) app=${2:?} && shift 2 ;;
        --both) both=${2:?} && shift 2 ;;
        --pc) pc=${2:?} && shift 2 ;;
        --phone) phone=${2:?} && shift 2 ;;
        --other-code) other=1 && shift ;;
        --twice) twice=1 && shift ;;
        --first-secs) first=${2:?} && shift 2 ;;
        --signal-phone) signal=${2:?} && shift 2 ;;
        *) usage ;;
    esac
done
[[ ( -z $signal || $signal =~ ^[0-9]+$ ) && $first =~ ^[0-9]+$ ]] || usage
[[ -z $app || $other = 0 && -z $pc ]] || usage
# Before anything is built or sent. The code is looked for in the folder as it is seen from here.
if [ -n "$app" ]; then
    [ -f "$app/networks.json" ] || { echo "--app: there is no networks.json in it" >&2; exit 1; }
    code="$(sed -n 's/^ *"code": *"\([0-9A-Za-z-]*\)".*$/\1/p' "$app/networks.json")"
    # Two would be on two lines.
    [[ $code =~ ^[0-9A-Za-z-]+$ ]] || {
        echo "--app: networks.json must hold exactly one network" >&2
        exit 1
    }
fi

: "${ADB:?set it to the path of adb}"
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Paths on the phone must reach adb as written, so Git Bash may not rewrite them.
adb() { MSYS_NO_PATHCONV=1 "$ADB" "$@"; }

# ANDROID_SERIAL, which adb reads itself, picks one of several phones or one over Wi-Fi.
[ "$(adb get-state 2>/dev/null | tr -d '\r')" = device ] || {
    echo "one phone must be connected, with USB debugging allowed (several: set ANDROID_SERIAL)" >&2
    exit 1
}

out="target/phone-checks/$name"
[ ! -e "$out" ] || { echo "$out exists already" >&2; exit 1; }

# PC_BIN and PHONE_BIN name binaries that are built already; without them both are built.
pc_bin=${PC_BIN:-}
if [ -z "$pc_bin$app" ]; then
    cargo build -p mesh-probe --release >&2
    pc_bin=target/release/mesh-probe
    [ -f "$pc_bin" ] || pc_bin=$pc_bin.exe
fi
phone_bin=${PHONE_BIN:-}
[ -n "$phone_bin" ] || phone_bin="$(bash tools/android-build.sh --release)"

# Named after the check, so that checks can run side by side.
remote=/data/local/tmp/mesh-probe-$name
rdir=$remote-run
pc_pid=""
cleanup() {
    [ -z "$pc_pid" ] || kill "$pc_pid" 2>/dev/null || true
    adb shell "[ -f $rdir/pid ] && kill \$(cat $rdir/pid) 2>/dev/null; rm -rf $remote $rdir" \
        >/dev/null 2>&1 || true
}
trap cleanup EXIT

mkdir -p "$out"
adb push "$phone_bin" "$remote" >/dev/null
adb shell "chmod 755 $remote && rm -rf $rdir && mkdir -p $rdir"
{
    echo "wifi_on=$(adb shell settings get global wifi_on | tr -d '\r')"
    echo "android=$(adb shell getprop ro.build.version.release | tr -d '\r')"
    echo "pc_options=$both $pc"
    echo "phone_options=$both $phone"
    echo "phone_does=$does other_end=$([ -n "$app" ] && echo app || echo probe)"
    echo "hold_secs=$hold other_code=$other twice=$twice signal_phone=${signal:-no}"
} >"$out/result.txt"

[ -n "$app" ] || code="$("$pc_bin" new)"
phone_code=$code
[ $other = 0 ] || phone_code="$("$pc_bin" new)"

# $1 as one word for the phone's shell, whatever is in it.
quoted() { printf "'%s'" "$(printf %s "$1" | sed "s/'/'\\\\''/g")"; }

# $1: suffix of the log files; $2: seconds to hold; $3: seconds before the phone's probe gets
# SIGINT, or empty.
run_pair() {
    local sfx=$1 secs=$2 sig=$3 pc_exit=0 phone_exit=0 phone_job theirs ours
    case $does in
        run)
            theirs="run --hold-secs $secs"
            ours=(run --hold-secs "$secs")
            ;;
        ask)
            theirs="ask --wait-secs $secs --model $(quoted "$model") --prompt $(quoted "$prompt")"
            ours=(answer --hold-secs "$secs" --model "$model")
            ;;
        answer)
            theirs="answer --hold-secs $secs --model $(quoted "$model")"
            ours=(ask --wait-secs "$secs" --model "$model" --prompt "$prompt")
            ;;
    esac
    # The phone's shell writes its own pid and becomes the probe, so the pid is the probe's.
    # shellcheck disable=SC2086
    adb shell "cd $rdir && echo \$\$ > pid && exec $remote $theirs --code $phone_code \
        --dir $rdir/id --label phone $both $phone" \
        >"$out/phone$sfx.raw" 2>&1 &
    phone_job=$!
    if [ -z "$app" ]; then
        # A model or a prompt may begin with a slash, which Git Bash would take for a path. The
        # folder is given as a relative one, so it needs no rewriting.
        # shellcheck disable=SC2086
        MSYS_NO_PATHCONV=1 "$pc_bin" "${ours[@]}" --code "$code" --dir "$out/id" --label pc $both $pc \
            >"$out/pc$sfx.log" 2>&1 &
        pc_pid=$!
    else
        pc_exit=app
    fi
    if [ -n "$sig" ]; then
        sleep "$sig"
        adb shell "kill -INT \$(cat $rdir/pid)"
    fi
    [ -z "$pc_pid" ] || wait "$pc_pid" || pc_exit=$?
    pc_pid=""
    wait "$phone_job" || phone_exit=$?
    tr -d '\r' <"$out/phone$sfx.raw" >"$out/phone$sfx.log"
    rm "$out/phone$sfx.raw"
    echo "run${sfx:--1} pc_exit=$pc_exit phone_exit=$phone_exit" >>"$out/result.txt"
}

[ $twice = 1 ] || first=$hold
run_pair "" "$first" "$signal"
[ $twice = 0 ] || run_pair -2 "$hold" ""

cat "$out/result.txt"
# All but what was answered (TEXT), which is in the logs.
shown='START|STOP|NOT_ASKED|ASKED|FIRST_PIECE|PIECE|ANSWERED|REQUEST|ENDED|REFUSED'
for log in "$out"/pc*.log "$out"/phone*.log; do
    [ -f "$log" ] || continue
    echo "== $log"
    grep -E "^(T\+[0-9.]+ ($shown)|SUMMARY|error: )" "$log" || true
done
