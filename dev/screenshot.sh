#!/usr/bin/env bash
# Headless screenshots of every screen and state for the UI polish rounds.
#
# Runs inside the dev container after `cargo build --release -p carrel-shell`:
#   dev/run.sh bash dev/screenshot.sh
#
# The whole set runs at the two review sizes, into out/shots/<size>/, and
# out/shots/index.html is a contact sheet grouped by screen.
#
#   CARREL_SHOT_SIZES="1366x768 1920x1080"   the sizes to shoot (default)
#   CARREL_SHOT_SIZE=1440x900                one size instead (optional)
#   CARREL_SHOT_THEME_A / CARREL_SHOT_THEME_B   theme ids (default light/study)
#   CARREL_SHOT_LANGUAGE=Svenska             words in another language
#   CARREL_SHOT_ONLY='^editor-'              shoot only names matching this
#                                            extended regex (a quick re-check)
#   CARREL_SHOT_JOBS=6                       processes that share the set
#                                            (default 6; 1 shoots in order)
#   CARREL_SHOT_SCALE=2                      draw at 2x: the size stays the
#                                            logical size, the PNG is twice it
#                                            (the website's 2560 px shots)
#   XDG_DATA_HOME=/work/out/xdg-data         use the fonts in its fonts/ dir
#                                            (Source Serif 4, as the image)
#
# Theme ids are deliberately just parameters: the theme round renames them
# without touching a shot. Use lowercase slugs, because they become file names;
# the editor, Settings and the empty command palette are shot in all six themes
# in `shoot_all`.
#
# Xvfb is already part of dev/Dockerfile; no GPU, compositor or display is
# needed. The shell runs with CARREL_FAKE_DAEMON=1, so every screen has
# deterministic data and the daemon is never required. A state that only the
# keyboard reaches is named as CARREL_SHOT_KEYS ("Down,Down,Return"); a letter
# in the palette is a key too ("ctrl+k,e,x,p" filters to "exp").
set -euo pipefail
cd "$(dirname "$0")/.."

theme_a=${CARREL_SHOT_THEME_A:-light}
theme_b=${CARREL_SHOT_THEME_B:-study}
if [ -n "${CARREL_SHOT_SIZE:-}" ]; then
    sizes=${CARREL_SHOT_SIZES:-$CARREL_SHOT_SIZE}
else
    sizes=${CARREL_SHOT_SIZES:-"1366x768 1920x1080"}
fi

# The set is shared out over several copies of this script. Each copy (a shard)
# has its own display, writing folder and output, and takes every n-th shot.
jobs=${CARREL_SHOT_JOBS:-6}
shard=${CARREL_SHOT_SHARD:-}
out="$PWD/out${shard:+/shots-shard-$shard}"
shots="$out/shots"
root="$out/screenshot-data"
rm -rf "$shots" "$root"

if [ -z "$shard" ] && [ "$jobs" -gt 1 ]; then
    mkdir -p "$shots/logs"
    pids=()
    for ((index = 0; index < jobs; index++)); do
        CARREL_SHOT_SHARD=$index CARREL_SHOT_JOBS=$jobs \
            bash dev/screenshot.sh >"$shots/logs/shard-$index.log" 2>&1 &
        pids+=($!)
    done
    failed=0
    for index in "${!pids[@]}"; do
        if ! wait "${pids[$index]}"; then
            cat "$shots/logs/shard-$index.log" >&2
            failed=1
        fi
        [ ! -d "$out/shots-shard-$index/shots" ] \
            || cp -r "$out/shots-shard-$index/shots/." "$shots/"
        rm -rf "$out/shots-shard-$index"
    done
    [ "$failed" = 0 ] || exit 1
    sizes=
fi
mkdir -p "$shots/logs" "$root/.carrel" "$root/Novel"

cat > "$root/The quiet morning.md" <<'EOF'
# The quiet morning

The kettle clicks off at six. I write at the kitchen table while the house is still **asleep**, and the first sentence arrives as if it had been waiting under the floorboards.

> A sentence is a small room. You walk in, close the door, and look around.

Some mornings the words come *slowly*.[^1](nostos:cite/quiet-mornings-42)

As the library puts it, [a sentence is a small room](nostos:cite/small-room-7) and the door closes behind you.[^2](nostos:cite/small-room-7)
EOF

cat > "$root/Novel/Chapter one.md" <<'EOF'
# Chapter one

The train left before the light did.
EOF

cat > "$root/Notes.md" <<'EOF'
# Notes

- buy ink
- fix the back gate
EOF

# Open the sample essay, not whichever file was written last.
cat > "$root/.carrel/state.json" <<'EOF'
{"last_file": "The quiet morning.md"}
EOF

# Every shot starts from this essay: a shot that types into the editor leaves
# an unsaved journal behind, and the next shot would recover it.
cp "$root/The quiet morning.md" "$out/essay.orig"

# Today's words for the bottom line and the hairline: 312 / 500.
printf '{"date": "%s", "words": 312}\n' "$(date +%F)" > "$root/.carrel/stats.json"

write_settings() {
    python3 - "$root" "$1" "$2" "$3" \
        "${CARREL_SHOT_FOCUS:-false}" "${CARREL_SHOT_GOAL:-numbers}" <<'PY'
import json, os, sys
root, theme, first_run, bottom_line, focus, goal = sys.argv[1:7]
settings = {
    "theme": theme,
    "day_theme": "light",
    "night_theme": "dark",
    "font": "serif",
    "font_size": 21,
    "daily_goal": 500,
    "goal_display": goal,
    "focus_mode": focus == "true",
    "show_bottom_line": bottom_line == "true",
    "typewriter_mode": False,
    "spellcheck": False,
    "clock": False,
    "language": os.environ.get("CARREL_SHOT_LANGUAGE", "English"),
    "keyboard": "us",
    "time_zone": "Local time",
    "sync_at_shutdown": False,
    "first_run_complete": first_run == "true",
}
with open(f"{root}/.carrel/settings.json", "w", encoding="utf-8") as handle:
    json.dump(settings, handle)
PY
}

export XDG_RUNTIME_DIR=/tmp/carrel-xdg${shard:+-$shard}
rm -rf "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
export NO_AT_BRIDGE=1
export GTK_A11Y=none
export GSK_RENDERER=cairo
export GDK_BACKEND=x11

display=:$((99 + ${shard:-0}))
shot_count=0
xvfb_pid=
app_pid=
size=
cleanup() {
    if [ -n "${app_pid:-}" ]; then
        kill "$app_pid" 2>/dev/null || true
        wait "$app_pid" 2>/dev/null || true
    fi
    if [ -n "${xvfb_pid:-}" ]; then
        kill "$xvfb_pid" 2>/dev/null || true
        wait "$xvfb_pid" 2>/dev/null || true
    fi
}
trap cleanup EXIT

scale=${CARREL_SHOT_SCALE:-1}
export GDK_SCALE=$scale

start_display() {
    physical=$(python3 -c 'import sys; w, h = sys.argv[1].split("x"); s = int(sys.argv[2]); print(f"{int(w) * s}x{int(h) * s}")' "$size" "$scale")
    Xvfb "$display" -screen 0 "${physical}x24" -nolisten tcp \
        >"$shots/logs/xvfb-$size.log" 2>&1 &
    xvfb_pid=$!
    sleep 1
}

stop_display() {
    kill "$xvfb_pid" 2>/dev/null || true
    wait "$xvfb_pid" 2>/dev/null || true
    xvfb_pid=
}

# shoot <name> <theme> <first-run true|false> <bottom-line true|false> <start> <battery> [extra env...]
# CARREL_SHOT_KEYS, CARREL_SHOT_FOCUS and CARREL_SHOT_GOAL come from the
# caller's environment, like the extra assignments below.
shoot() {
    name=$1
    theme=$2
    first_run=$3
    bottom_line=$4
    start=$5
    battery=${6:-}
    shift 6 || true
    if [ -n "${CARREL_SHOT_ONLY:-}" ] && ! [[ "$name" =~ $CARREL_SHOT_ONLY ]]; then
        return 0
    fi
    if [ -n "$shard" ] && [ $((shot_count++ % jobs)) -ne "$shard" ]; then
        return 0
    fi
    write_settings "$theme" "$first_run" "$bottom_line"
    cp "$out/essay.orig" "$root/The quiet morning.md"
    rm -rf "$root/.carrel/journal"
    rm -f "$root"/Untitled*.md "$root"/Chapter\ two.md
    env CARREL_WRITING_DIR="$root" DISPLAY="$display" \
        CARREL_FAKE_DAEMON=1 CARREL_START_SCREEN="$start" CARREL_BATTERY="$battery" \
        CARREL_WINDOW_SIZE="$size" \
        CARREL_SHOT_STORAGE_FREE_BYTES="${CARREL_SHOT_STORAGE_FREE_BYTES:-13314398208}" \
        CARREL_SHOT_STORAGE_TOTAL_BYTES="${CARREL_SHOT_STORAGE_TOTAL_BYTES:-68719476736}" \
        CARREL_SHOT_BRIGHTNESS_PERCENT="${CARREL_SHOT_BRIGHTNESS_PERCENT:-none}" \
        "$@" ./target/release/carrel-shell \
        >"$shots/logs/app-$size-$name.log" 2>&1 &
    app_pid=$!
    sleep 2.5
    if ! kill -0 "$app_pid" 2>/dev/null; then
        echo "carrel-shell exited before $name at $size; see out/shots/logs/app-$size-$name.log" >&2
        cat "$shots/logs/app-$size-$name.log" >&2
        exit 1
    fi
    DISPLAY="$display" import -window root "$shots/$size/$name.png"
    kill "$app_pid" 2>/dev/null || true
    wait "$app_pid" 2>/dev/null || true
    app_pid=
}

shoot_all() {
    echo "--- $size ---"
    mkdir -p "$shots/$size"

    # The editor in every theme, then the bottom line toggled with F1, focus
    # mode, the hairline goal and an empty new file (Ctrl+N).
    for slug in light sepia mist study dark high-contrast; do
        shoot editor-$slug "$slug" true true editor ""
    done
    CARREL_SHOT_KEYS="F1" shoot editor-$theme_a-bottom-off "$theme_a" true true editor ""
    CARREL_SHOT_FOCUS=true shoot editor-$theme_a-focus "$theme_a" true true editor ""
    CARREL_SHOT_GOAL=hairline shoot editor-$theme_a-hairline "$theme_a" true true editor ""
    CARREL_SHOT_GOAL=hairline shoot editor-$theme_b-hairline "$theme_b" true true editor ""
    CARREL_SHOT_KEYS="ctrl+n" shoot editor-$theme_a-empty "$theme_a" true true editor ""
    # Low storage (issue #118): one quiet line above the bottom line, never a pop-up.
    CARREL_SHOT_STORAGE_FREE_BYTES=471859200 CARREL_SHOT_STORAGE_TOTAL_BYTES=34359738368 \
        shoot editor-storage-low-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_STORAGE_FREE_BYTES=471859200 CARREL_SHOT_STORAGE_TOTAL_BYTES=34359738368 \
        shoot editor-storage-low-$theme_b "$theme_b" true true editor ""

    # Files: the list, the rename bar (F2) and the delete confirmation (Del).
    shoot files-list-$theme_a "$theme_a" true true files ""
    CARREL_SHOT_KEYS="Down,Down,F2" shoot files-rename-$theme_a "$theme_a" true true files ""
    CARREL_SHOT_KEYS="Down,Down,Delete" shoot files-delete-$theme_a "$theme_a" true true files ""

    # --- UI round 6 (Files, issue #27) -------------------------------------
    # Type-to-search, the Recent group, a marked conflict copy with its
    # resolution card, and the move list. Light (theme_a) and dark (theme_b)
    # for the six review states, then every theme for the new Conflict tag.
    mkdir -p "$root/Letters"
    cat > "$root/Letters/Letters.md" <<'EOF'
# Letters

The reply took a week to arrive.
EOF
    cat > "$root/Novel/Chapter two.md" <<'EOF'
# Chapter two

The platform emptied in the rain.
EOF
    conflict="Notes (conflict 2026-11-13 0912 from Studio).md"
    cat > "$root/$conflict" <<'EOF'
# Notes

- buy ink
- call the studio back
EOF
    python3 - "$root" <<'PY'
import json, sys
path = f"{sys.argv[1]}/.carrel/state.json"
try:
    with open(path, encoding="utf-8") as handle:
        state = json.load(handle)
except (OSError, ValueError):
    state = {}
state["last_file"] = "The quiet morning.md"
state["recent"] = [
    "The quiet morning.md",
    "Novel/Chapter one.md",
    "Notes.md",
    "Letters/Letters.md",
    "Novel/Chapter two.md",
]
with open(path, "w", encoding="utf-8") as handle:
    json.dump(state, handle)
PY

    shoot files-recent-$theme_a "$theme_a" true true files ""
    shoot files-recent-$theme_b "$theme_b" true true files ""
    CARREL_SHOT_KEYS="c,h,a,p,t,e,r" shoot files-search-$theme_a "$theme_a" true true files ""
    CARREL_SHOT_KEYS="c,h,a,p,t,e,r" shoot files-search-$theme_b "$theme_b" true true files ""
    CARREL_SHOT_KEYS="z,z,z,q,x" shoot files-search-none-$theme_a "$theme_a" true true files ""
    CARREL_SHOT_KEYS="z,z,z,q,x" shoot files-search-none-$theme_b "$theme_b" true true files ""
    CARREL_SHOT_KEYS="c,o,n,f,l,i,c,t" shoot files-conflict-$theme_a "$theme_a" true true files ""
    CARREL_SHOT_KEYS="c,o,n,f,l,i,c,t" shoot files-conflict-$theme_b "$theme_b" true true files ""
    CARREL_SHOT_KEYS="c,o,n,f,l,i,c,t,Return" shoot files-conflict-dialog-$theme_a "$theme_a" true true files ""
    CARREL_SHOT_KEYS="c,o,n,f,l,i,c,t,Return" shoot files-conflict-dialog-$theme_b "$theme_b" true true files ""
    CARREL_SHOT_KEYS="shift+m" shoot files-move-$theme_a "$theme_a" true true files ""
    CARREL_SHOT_KEYS="shift+m" shoot files-move-$theme_b "$theme_b" true true files ""
    for slug in light sepia mist study dark high-contrast; do
        CARREL_SHOT_KEYS="c,o,n,f,l,i,c,t" shoot files-theme-$slug "$slug" true true files ""
    done
    rm -f "$root/$conflict"
    # --- end UI round 6 (Files) --------------------------------------------

    # Trash (issue #119): a list with the original folder and deletion date,
    # the empty confirmation, and the empty state.
    seed_trash() {
        rm -rf "$root/.carrel/trash"
        mkdir -p "$root/.carrel/trash/1763200800123/Novel" \
            "$root/.carrel/trash/1763100000456" \
            "$root/.carrel/trash/1763000000789/Letters"
        printf '# Chapter one\n\nThe train left before the light did.\n' \
            > "$root/.carrel/trash/1763200800123/Novel/Chapter one.md"
        cat > "$root/.carrel/trash/1763200800123/.carrel-trash.json" <<'EOF'
{"version": 1, "rel": "Novel/Chapter one.md", "is_dir": false, "deleted_at": 1763200800123, "journals": []}
EOF
        printf '# Old draft\n\nNot for this book.\n' \
            > "$root/.carrel/trash/1763100000456/Old draft.md"
        cat > "$root/.carrel/trash/1763100000456/.carrel-trash.json" <<'EOF'
{"version": 1, "rel": "Old draft.md", "is_dir": false, "deleted_at": 1763100000456, "journals": []}
EOF
        printf '# Letter\n' > "$root/.carrel/trash/1763000000789/Letters/Letter.md"
        cat > "$root/.carrel/trash/1763000000789/.carrel-trash.json" <<'EOF'
{"version": 1, "rel": "Letters", "is_dir": true, "deleted_at": 1763000000789, "journals": []}
EOF
    }
    seed_trash
    shoot trash-list-$theme_a "$theme_a" true true trash ""
    shoot trash-list-$theme_b "$theme_b" true true trash ""
    seed_trash
    CARREL_SHOT_KEYS="e" shoot trash-empty-confirm-$theme_a "$theme_a" true true trash ""
    CARREL_SHOT_KEYS="e" shoot trash-empty-confirm-$theme_b "$theme_b" true true trash ""
    seed_trash
    CARREL_SHOT_KEYS="e,Right,Return" shoot trash-empty-$theme_a "$theme_a" true true trash ""
    CARREL_SHOT_KEYS="e,Right,Return" shoot trash-empty-$theme_b "$theme_b" true true trash ""
    rm -rf "$root/.carrel/trash"

    # --- History and Export/Import (issue #30) ---
    # History: the diff preview against the current text in every theme, a
    # second version, and the restore confirmation in light and dark.
    for slug in light sepia mist study dark high-contrast; do
        shoot history-diff-$slug "$slug" true true history ""
    done
    CARREL_SHOT_KEYS="Down" shoot history-version-$theme_a "$theme_a" true true history ""
    CARREL_SHOT_KEYS="Down" shoot history-version-$theme_b "$theme_b" true true history ""
    CARREL_SHOT_KEYS="Return" shoot history-restore-$theme_a "$theme_a" true true history ""
    CARREL_SHOT_KEYS="Return" shoot history-restore-$theme_b "$theme_b" true true history ""
    # --- end History and Export/Import ---


    # Quotes palette: typing `@` in the editor opens it at the caret. The shell
    # types the text itself (CARREL_SHOT_QUOTE_TEXT), in both themes, then the
    # empty states.
    q=$'\n\nNothing in the library says it better: @attention'
    shoot quotes-$theme_a "$theme_a" true true editor "" CARREL_SHOT_QUOTE_TEXT="$q"
    shoot quotes-$theme_b "$theme_b" true true editor "" CARREL_SHOT_QUOTE_TEXT="$q"
    shoot quotes-bare-$theme_a "$theme_a" true true editor "" CARREL_SHOT_QUOTE_TEXT=$'\n\n@'
    shoot quotes-empty-$theme_a "$theme_a" true true editor "" CARREL_FAKE_LIBRARY=empty CARREL_SHOT_QUOTE_TEXT=$'\n\n@'
    shoot quotes-unavailable-$theme_a "$theme_a" true true editor "" CARREL_FAKE_LIBRARY=unavailable CARREL_SHOT_QUOTE_TEXT=$'\n\n@'
    shoot quotes-nomatch-$theme_a "$theme_a" true true editor "" CARREL_SHOT_QUOTE_TEXT=$'\n\n@zzzqx'

    # Command palette: empty in every theme, filtered to "exp", a file match
    # ("chapter" → Open: Novel/Chapter one) and open over the Files screen.
    for slug in light sepia mist study dark high-contrast; do
        CARREL_SHOT_KEYS="ctrl+k" shoot palette-$slug "$slug" true true editor ""
    done
    CARREL_SHOT_KEYS="ctrl+k,e,x,p" shoot palette-filter-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_KEYS="ctrl+k,e,x,p" shoot palette-filter-dark dark true true editor ""
    CARREL_SHOT_KEYS="ctrl+k,c,h,a,p,t,e,r" shoot palette-file-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_KEYS="ctrl+k,c,h,a,p,t,e,r" shoot palette-file-dark dark true true editor ""
    CARREL_SHOT_KEYS="ctrl+k" shoot palette-files-$theme_a "$theme_a" true true files ""

    # The key sheet, and the one line an empty document shows.
    CARREL_SHOT_KEYS="ctrl+slash" shoot keysheet-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_KEYS="ctrl+slash" shoot keysheet-dark dark true true editor ""
    CARREL_SHOT_KEYS="ctrl+n" shoot editor-dark-empty dark true true editor ""

    # ------------------------------------------------------------------
    # Sync and Wi-Fi (issue #29): every state, light and dark.
    # ------------------------------------------------------------------
    # The Sync screen remembers which services it paired (`.carrel/sync-ui.json`,
    # written by the shell). Every shot below starts from a device whose memory
    # is cleared, unless the shot names a service with CARREL_SHOT_PAIRED.
    shoot_memory() {
        rm -f "$root/.carrel/sync-ui.json"
        if [ -n "${CARREL_SHOT_PAIRED:-}" ]; then
            printf '{"paired": ["%s"]}\n' "$CARREL_SHOT_PAIRED" \
                > "$root/.carrel/sync-ui.json"
        fi
        shoot "$@"
    }
    # Sync: the state is the hero. Unpaired choices, up to date, a first
    # sync waiting, a sync in progress with counts, a server failure, no
    # Wi-Fi with its one action, and the unpair confirmation.
    shoot_memory sync-unpaired-$theme_a "$theme_a" true true sync "" CARREL_FAKE_SYNC=unpaired
    shoot_memory sync-unpaired-$theme_b "$theme_b" true true sync "" CARREL_FAKE_SYNC=unpaired
    CARREL_SHOT_PAIRED=nostos shoot_memory sync-up-to-date-$theme_a "$theme_a" true true sync ""
    CARREL_SHOT_PAIRED=nostos shoot_memory sync-up-to-date-$theme_b "$theme_b" true true sync ""
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-ready-$theme_a "$theme_a" true true sync "" CARREL_FAKE_SYNC=never
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-ready-$theme_b "$theme_b" true true sync "" CARREL_FAKE_SYNC=never
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-syncing-$theme_a "$theme_a" true true sync "" CARREL_FAKE_SYNC=syncing
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-syncing-$theme_b "$theme_b" true true sync "" CARREL_FAKE_SYNC=syncing
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-error-$theme_a "$theme_a" true true sync "" CARREL_FAKE_SYNC=error
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-error-$theme_b "$theme_b" true true sync "" CARREL_FAKE_SYNC=error
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-no-wifi-$theme_a "$theme_a" true true sync "" CARREL_FAKE_SYNC=no-wifi
    CARREL_SHOT_PAIRED=nostos \
        shoot_memory sync-no-wifi-$theme_b "$theme_b" true true sync "" CARREL_FAKE_SYNC=no-wifi
    CARREL_SHOT_PAIRED=nostos CARREL_SHOT_KEYS="Down,Down,Down,Return" \
        shoot_memory sync-unpair-confirm-$theme_a "$theme_a" true true sync ""
    # Pairing: the code with its QR and one sentence, each backend.
    shoot_memory sync-pair-nostos-$theme_a "$theme_a" true true pair-nostos ""
    shoot_memory sync-pair-nostos-$theme_b "$theme_b" true true pair-nostos ""
    shoot_memory sync-pair-selfhosted-$theme_a "$theme_a" true true pair-selfhosted ""
    shoot_memory sync-pair-selfhosted-code-$theme_a "$theme_a" true true pair-selfhosted-code ""
    shoot_memory sync-pair-gdrive-$theme_a "$theme_a" true true pair-gdrive ""
    # "Paired." holds for a beat before Sync returns; this lands inside it.
    CARREL_FAKE_PAIR=approved \
        shoot_memory sync-paired-beat-$theme_a "$theme_a" true true pair-nostos ""

    # Wi-Fi: the scan with icons, the field under its network, the two
    # inline errors, a hidden network, no networks, and Forget.
    shoot_memory wifi-scan-$theme_a "$theme_a" true true wifi ""
    shoot_memory wifi-scan-$theme_b "$theme_b" true true wifi ""
    CARREL_SHOT_KEYS="Down,Return" shoot_memory wifi-password-$theme_a "$theme_a" true true wifi ""
    CARREL_SHOT_KEYS="Down,Return" shoot_memory wifi-password-$theme_b "$theme_b" true true wifi ""
    CARREL_SHOT_KEYS="Down,Return,Return" \
        shoot_memory wifi-empty-password-$theme_a "$theme_a" true true wifi ""
    CARREL_SHOT_KEYS="Down,Down,Return" shoot_memory wifi-error-$theme_a "$theme_a" true true wifi ""
    CARREL_SHOT_KEYS="Down,Down,Return" shoot_memory wifi-error-$theme_b "$theme_b" true true wifi ""
    CARREL_SHOT_KEYS="Down,Down,Down,Down,Return" \
        shoot_memory wifi-other-network-$theme_a "$theme_a" true true wifi ""
    shoot_memory wifi-no-networks-$theme_a "$theme_a" true true wifi "" CARREL_FAKE_WIFI_EMPTY=1
    CARREL_SHOT_KEYS="F" shoot_memory wifi-forget-confirm-$theme_a "$theme_a" true true wifi ""
    # Opened from Sync to fix a failed sync: the screen says why it is here.
    CARREL_SHOT_PAIRED=nostos CARREL_SHOT_KEYS="Return" \
        shoot_memory wifi-from-sync-$theme_a "$theme_a" true true sync "" CARREL_FAKE_SYNC=no-wifi
    # Every theme on both screens: the hero, the danger colour, the icons and
    # the inline field all come from theme tokens only.
    for slug in light sepia mist study dark high-contrast; do
        CARREL_SHOT_PAIRED=nostos shoot_memory sync-themes-$slug "$slug" true true sync ""
        CARREL_SHOT_KEYS="Down,Return" shoot_memory wifi-themes-$slug "$slug" true true wifi ""
    done
    # ------------------------------------------------------------------
    # end Sync and Wi-Fi (issue #29)
    # ------------------------------------------------------------------

    # --- History and Export/Import (issue #30) ---
    # Export and Import: one screen with three rows and one action. Every
    # state in light and dark; the three rows in every theme. `shot_export`
    # forgets the remembered choices between shots, so each starts from the
    # defaults the writer sees on a fresh device.
    shot_export() {
        rm -f "$root/.carrel/export.json"
        shoot "$@"
    }
    for slug in light sepia mist study dark high-contrast; do
        shot_export export-configure-$slug "$slug" true true export ""
    done
    for slug in "$theme_a" "$theme_b"; do
        CARREL_SHOT_KEYS="Right,Down,Right" shot_export export-folder-$slug \
            "$slug" true true export ""
        CARREL_FAKE_NO_DRIVE=1 shot_export export-no-drive-$slug \
            "$slug" true true export ""
        CARREL_FAKE_SLOW_EXPORT=1 CARREL_SHOT_KEYS="Down,Right,Right,Return" \
            shot_export export-running-$slug "$slug" true true export ""
        CARREL_SHOT_KEYS="Down,Right,Right,Return" shot_export export-docx-done-$slug \
            "$slug" true true export ""
        CARREL_FAKE_EXPORT_ERROR=1 CARREL_SHOT_KEYS="Down,Right,Right,Return" \
            shot_export export-error-$slug "$slug" true true export ""
        CARREL_SHOT_KEYS="i" shot_export import-configure-$slug \
            "$slug" true true export ""
        CARREL_FAKE_SLOW_IMPORT=1 CARREL_SHOT_KEYS="i,Return" \
            shot_export import-running-$slug "$slug" true true export ""
        CARREL_SHOT_KEYS="i,Return" shot_export import-done-$slug \
            "$slug" true true export ""
    done
    # --- end History and Export/Import ---

    # --- UI round 7 (issue #28): Settings in groups, update ready, first run ---
    # Settings: every theme at the top (Look group, Theme row), then the
    # middle and the bottom rows and the ready update row, light and dark.
    for slug in light sepia mist study dark high-contrast; do
        CARREL_SETTINGS_SELECT=1 shoot settings-$slug "$slug" true true settings ""
    done
    CARREL_SETTINGS_SELECT=1 shoot settings-automatic automatic true true settings ""
    CARREL_SETTINGS_SELECT=0 shoot update-ready-$theme_a "$theme_a" true true settings ""
    CARREL_SETTINGS_SELECT=0 shoot update-ready-$theme_b "$theme_b" true true settings ""
    CARREL_SETTINGS_SELECT=7 shoot settings-middle-$theme_a "$theme_a" true true settings ""
    CARREL_SETTINGS_SELECT=7 shoot settings-middle-$theme_b "$theme_b" true true settings ""
    CARREL_SETTINGS_SELECT=99 shoot settings-bottom-$theme_a "$theme_a" true true settings ""
    CARREL_SETTINGS_SELECT=99 shoot settings-bottom-$theme_b "$theme_b" true true settings ""
    # Storage (issue #118): the Device row with normal space, then low space
    # with the one quiet line and the Trash destination on Enter.
    # With a fixed theme and no ready-update row, Device has five rows after
    # Look, Writing and Connections: Storage is row 16 (About is 18).
    CARREL_FAKE_UPDATE=none CARREL_SETTINGS_SELECT=16 \
        shoot settings-storage-$theme_a "$theme_a" true true settings ""
    CARREL_FAKE_UPDATE=none CARREL_SETTINGS_SELECT=16 \
        shoot settings-storage-$theme_b "$theme_b" true true settings ""
    CARREL_FAKE_UPDATE=none CARREL_SETTINGS_SELECT=16 CARREL_SHOT_STORAGE_FREE_BYTES=471859200 \
        CARREL_SHOT_STORAGE_TOTAL_BYTES=34359738368 \
        shoot settings-storage-low-$theme_a "$theme_a" true true settings ""
    CARREL_FAKE_UPDATE=none CARREL_SETTINGS_SELECT=16 CARREL_SHOT_STORAGE_FREE_BYTES=471859200 \
        CARREL_SHOT_STORAGE_TOTAL_BYTES=34359738368 \
        shoot settings-storage-low-$theme_b "$theme_b" true true settings ""
    # Brightness (issue #115): Device > Brightness with a fake 60 % backlight.
    # With a fixed theme and no ready-update row, Brightness is row 13.
    CARREL_SHOT_BRIGHTNESS_PERCENT=60 CARREL_FAKE_UPDATE=none CARREL_SETTINGS_SELECT=13 \
        shoot settings-brightness-$theme_a "$theme_a" true true settings ""
    CARREL_SHOT_BRIGHTNESS_PERCENT=60 CARREL_FAKE_UPDATE=none CARREL_SETTINGS_SELECT=13 \
        shoot settings-brightness-$theme_b "$theme_b" true true settings ""
    # The Look sample follows a font and size change at once: Mono at 24 px.
    CARREL_SHOT_KEYS="Right,Right,Down,Right,Right,Right,Right,Right" \
        CARREL_SETTINGS_SELECT=2 shoot settings-look-mono-large-$theme_a "$theme_a" true true settings ""

    # First run: the welcome screen with its prefilled answers, the sync step,
    # and each list opened from a row, light and dark.
    shoot first-run-welcome-$theme_a "$theme_a" false true first-run ""
    shoot first-run-welcome-$theme_b "$theme_b" false true first-run ""
    CARREL_SHOT_KEYS="Home,Return" shoot first-run-language-$theme_a "$theme_a" false true first-run ""
    CARREL_SHOT_KEYS="Home,Return" shoot first-run-language-$theme_b "$theme_b" false true first-run ""
    CARREL_SHOT_KEYS="Home,Down,Return" shoot first-run-keyboard-$theme_a "$theme_a" false true first-run ""
    CARREL_SHOT_KEYS="Home,Down,Return" shoot first-run-keyboard-$theme_b "$theme_b" false true first-run ""
    CARREL_SHOT_KEYS="Home,Down,Down,Return" shoot first-run-timezone-$theme_a "$theme_a" false true first-run ""
    CARREL_SHOT_KEYS="Home,Down,Down,Return" shoot first-run-timezone-$theme_b "$theme_b" false true first-run ""
    CARREL_SHOT_KEYS="Return" shoot first-run-sync-$theme_a "$theme_a" false true first-run ""
    CARREL_SHOT_KEYS="Return" shoot first-run-sync-$theme_b "$theme_b" false true first-run ""
    # --- end UI round 7 (issue #28) ---

    # --- UI round 5 (Editor, issue #32) ---
    # The writing surface: an existing file, an empty one, a selected phrase,
    # Markdown markers and lists, citations, a quote and the typewriter line.
    # Light (theme_a) and Writer's Study (theme_b), plus selection in High
    # contrast.
    set_editor_file() {
        python3 - "$root" "$1" <<'PY'
import json, sys
path = f"{sys.argv[1]}/.carrel/state.json"
try:
    with open(path, encoding="utf-8") as handle:
        state = json.load(handle)
except (OSError, ValueError):
    state = {}
state["last_file"] = sys.argv[2]
with open(path, "w", encoding="utf-8") as handle:
    json.dump(state, handle)
PY
    }
    cat > "$root/Markers.md" <<'EOF'
# Markers, all of them

The **first sentence** is bold, the *second* is soft, and a _careful_ word keeps its underscores. A long paragraph gives the page its rhythm and shows where a line wraps at the column's edge, which is the measure the eye follows down the page.

- buy ink
- fix the back gate
1. sharpen every pencil
2. fill the inkwell

> A sentence is a small room. You walk in, close the door, and look around.
EOF
    python3 - "$root/Long.md" <<'PY'
import sys
parts = ["# A long morning", ""]
for index in range(1, 61):
    parts.append(
        f"Paragraph {index}. The kettle clicks off at six and the house is still asleep "
        "while the first sentence arrives under the floorboards, as if it had been "
        "waiting there all night."
    )
    parts.append("")
open(sys.argv[1], "w", encoding="utf-8").write("\n".join(parts))
PY
    long_middle=$(python3 - "$root/Long.md" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
print(text.index("Paragraph 30."))
PY
)

    set_editor_file "The quiet morning.md"
    shoot editor-existing-$theme_a "$theme_a" true true editor ""
    shoot editor-existing-$theme_b "$theme_b" true true editor ""

    CARREL_SHOT_KEYS="ctrl+n" shoot editor-empty-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_KEYS="ctrl+n" shoot editor-empty-$theme_b "$theme_b" true true editor ""

    CARREL_SHOT_SELECT="21:29" shoot editor-selection-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_SELECT="21:29" shoot editor-selection-$theme_b "$theme_b" true true editor ""
    CARREL_SHOT_SELECT="21:29" shoot editor-selection-high-contrast high-contrast true true editor ""

    set_editor_file "Markers.md"
    CARREL_SHOT_SELECT="0:0" shoot editor-markdown-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_SELECT="0:0" shoot editor-markdown-$theme_b "$theme_b" true true editor ""
    shoot editor-quote-$theme_a "$theme_a" true true editor ""
    shoot editor-quote-$theme_b "$theme_b" true true editor ""

    cat > "$root/Citations.md" <<'EOF'
# Citations

The kettle clicks off at six.[^1](nostos:cite/quiet-mornings-42)

An imported file may carry a bare target: nostos:cite/field-notes-12.

A quoted source keeps its words [a sentence is a small room](nostos:cite/small-room-7) and the marker stays quiet.
EOF
    set_editor_file "Citations.md"
    shoot editor-citations-$theme_a "$theme_a" true true editor ""
    shoot editor-citations-$theme_b "$theme_b" true true editor ""

    set_editor_file "Long.md"
    CARREL_SHOT_SELECT="$long_middle:0" shoot editor-typewriter-$theme_a "$theme_a" true true editor ""
    CARREL_SHOT_SELECT="$long_middle:0" shoot editor-typewriter-$theme_b "$theme_b" true true editor ""

    # Back to the essay, so the battery shots below see the same page.
    set_editor_file "The quiet morning.md"
    # --- end UI round 5 (Editor, issue #32) ---

    # Battery: charging on the bottom line, low on the line, low and critical
    # with the line hidden (the note shows for 5 s at 10 % and 5 %).
    shoot battery-charging-$theme_a "$theme_a" true true editor "18,charging"
    shoot battery-low-line-$theme_a "$theme_a" true true editor "10"
    shoot battery-low-hidden-$theme_a "$theme_a" true false editor "10"
    shoot battery-critical-$theme_a "$theme_a" true false editor "5"
}

for size in $sizes; do
    case "$size" in
        [0-9]*x[0-9]*) ;;
        *) echo "bad screen size: $size" >&2; exit 2 ;;
    esac
    start_display
    shoot_all
    stop_display
done

# The parent of the shards builds the sheet from all of them.
[ -z "$shard" ] || exit 0
if [ -z "$sizes" ]; then
    sizes=$(find "$shots" -mindepth 1 -maxdepth 1 -type d ! -name logs -printf '%f\n' | sort)
fi

# Contact sheet: one section per screen, images from every size, file names as
# captions. Relative paths keep it usable from the worktree.
python3 - "$shots" <<'PY'
import html, pathlib, sys

shots = pathlib.Path(sys.argv[1])
screens = [
    "editor", "files", "trash", "history", "quotes", "palette", "keysheet",
    "sync", "wifi", "export", "import", "settings", "first-run", "battery",
    "update",
]
preferred = ["1366x768", "1920x1080"]
sizes = [name for name in preferred if (shots / name).is_dir()]
sizes += sorted(
    path.name for path in shots.iterdir()
    if path.is_dir() and path.name != "logs" and path.name not in preferred
)
names = sorted({path.stem for size in sizes for path in (shots / size).glob("*.png")})

def screen_of(name):
    for screen in screens:
        if name == screen or name.startswith(screen + "-"):
            return screen
    return "other"

groups = {}
for name in names:
    groups.setdefault(screen_of(name), []).append(name)

titles = {
    "first-run": "First run", "wifi": "Wi-Fi", "update": "Update",
    "palette": "Command palette", "keysheet": "Key sheet",
}
page = []
page.append("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">")
page.append("<title>Carrel screenshots</title>")
page.append(
    "<style>"
    "body{background:#f6f4ee;color:#262523;font-family:system-ui,sans-serif;"
    "margin:28px;line-height:1.4}"
    "h1{font-weight:500;margin:0 0 4px}p.note{color:#6b6862;margin:0 0 18px}"
    "h2{font-weight:500;margin:38px 0 10px;border-top:1px solid #d8d2c6;"
    "padding-top:14px}"
    ".shots{display:grid;grid-template-columns:repeat(auto-fill,minmax(430px,1fr));"
    "gap:16px}"
    "figure{margin:0}img{width:100%;height:auto;border:1px solid #d8d2c6;"
    "display:block}"
    "figcaption{font:12px ui-monospace,monospace;color:#6b6862;margin-top:4px}"
    "</style></head><body>"
)
page.append("<h1>Carrel screenshots</h1>")
page.append(
    f"<p class=\"note\">{len(names)} states at {', '.join(sizes)}. "
    "Generated by dev/screenshot.sh; every image is a full screen capture.</p>"
)
for screen in screens + ["other"]:
    entries = groups.get(screen)
    if not entries:
        continue
    page.append(f"<h2>{html.escape(titles.get(screen, screen.capitalize()))}</h2>")
    page.append("<div class=\"shots\">")
    for name in entries:
        for size in sizes:
            if not (shots / size / f"{name}.png").is_file():
                continue
            caption = html.escape(f"{size} · {name}.png")
            page.append(
                f"<figure><img src=\"{size}/{name}.png\" alt=\"{html.escape(name)}\" "
                f"loading=\"lazy\"><figcaption>{caption}</figcaption></figure>"
            )
    page.append("</div>")
page.append("</body></html>")
(shots / "index.html").write_text("\n".join(page) + "\n", encoding="utf-8")
print(f"contact sheet: {shots / 'index.html'} ({len(names)} states)")
PY

echo "wrote:"
for size in $sizes; do
    echo "  out/shots/$size ($(find "$shots/$size" -name '*.png' | wc -l) images)"
done
echo "  out/shots/index.html"

echo "--- app logs (empty is good) ---"
for log in "$shots"/logs/app-*.log; do
    [ -s "$log" ] && { echo "$log:"; cat "$log"; }
done
true
