#!/bin/zsh
set -euo pipefail
cd "${0:A:h}"
app="$HOME/Applications/Trash Cache.app"
id=local.trash-cache
agent="$HOME/Library/LaunchAgents/$id.plist"
domain="gui/$(id -u)"
bundle='dist/Trash Cache.app'
codesign --verify --strict "$bundle"
if [[ -L "$app" || -L "$agent" ]]; then
    echo "Путь установки занят символической ссылкой." >&2
    exit 1
fi
if [[ -e "$app" ]]; then
    [[ "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" == "$id" ]] || exit 1
fi
if [[ -e "$agent" ]]; then
    [[ "$(plutil -extract Label raw "$agent")" == "$id" ]] || exit 1
fi
mkdir -p "$HOME/Applications" "$HOME/Library/LaunchAgents"
if launchctl print "$domain/$id" >/dev/null 2>&1; then
    launchctl bootout "$domain/$id"
fi
ditto "$bundle" "$app"
codesign --verify --strict "$app"
plutil -create xml1 "$agent"
plutil -insert Label -string "$id" "$agent"
plutil -insert ProgramArguments -array "$agent"
plutil -insert ProgramArguments.0 -string "$app/Contents/MacOS/trash-cache" "$agent"
plutil -insert RunAtLoad -bool true "$agent"
plutil -insert LimitLoadToSessionType -string Aqua "$agent"
chmod 644 "$agent"
plutil -lint "$agent"
launchctl enable "$domain/$id"
launchctl bootstrap "$domain" "$agent"
sleep 1
launchctl print "$domain/$id" | grep -E 'state =|program =|pid ='
