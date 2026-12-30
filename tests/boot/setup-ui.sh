#!/bin/bash
# setup-ui must ask a question again as text when the graphical screen fails.
#   dev/run.sh bash tests/boot/setup-ui.sh
# cage, session-env and whiptail are replaced by small stand-ins.
set -u
cd "$(dirname "$0")/../.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/run"
sed -e "s|/run/carrel|$work/run|g" -e "s|/usr/lib/carrel/|$work/|g" \
    -e "s|/usr/bin/cage|$work/cage|g" -e "s|systemd-cat -t carrel-setup|cat|" \
    -e "s|/dev/tty1|/dev/null|g" \
    image/mkosi.extra/usr/lib/carrel/setup-ui >"$work/setup-ui"
printf '#!/bin/sh\n: >"%s/run/session.env"\n' "$work" >"$work/session-env"
printf '#!/bin/sh\necho text-answer >&2\n' >"$work/whiptail"
chmod +x "$work/session-env" "$work/whiptail"
PATH="$work:$PATH"

check() { # NAME EXPECTED ACTUAL
    [ "$2" = "$3" ] && { echo "ok   $1"; return; }
    echo "FAIL $1: expected '$2', got '$3'"
    exit 1
}
fake_cage() { printf '#!/bin/bash\n%s\n' "$1" >"$work/cage"; chmod +x "$work/cage"; }
ask() { # the answer to one menu and which screens were used
    rm -f "$work/run/software-render"
    (
        log() { echo "$*" >>"$work/log"; }
        : >"$work/log"
        . "$work/setup-ui"
        ui_start
        ui_menu "Title" "Text" back one "First" "" "" two "Second" "" ""
        status=$?
        echo "$status $UI_VALUE $(tr '\n' ';' <"$work/log")"
        ui_stop
    )
}

fake_cage 'echo ready; read -r q; printf "ok\ttwo\n"; read -r q'
check "an answer" "0 two graphical screens;" "$(ask)"
fake_cage 'echo ready; read -r q; echo cancel; read -r q'
check "Esc" "1  graphical screens;" "$(ask)"
fake_cage 'exit 1'
check "graphics never start" "0 text-answer text screens;" "$(ask)"
fake_cage 'echo ready; read -r q; exit 1'
check "graphics stop during a question" \
    "0 text-answer graphical screens;the graphical screen stopped;text screens;" "$(ask)"
fake_cage "[ -e '$work/run/software-render' ] || exit 1; echo ready; read -r q; printf 'ok\tone\n'; read -r q"
check "software drawing works" "0 one graphical screens (drawn in software);" "$(ask)"
echo "setup-ui: PASS"
