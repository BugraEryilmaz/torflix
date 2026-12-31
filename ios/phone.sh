#!/bin/sh
# Put the app on the owner's iPhone and keep its signature fresh, with
# Apple's own tools. A free Apple account signs for seven days.
#
#   ios/phone.sh install      build this checkout, sign it and install it
#   ios/phone.sh renew        sign what was installed again, when it is due
#   ios/phone.sh renew now    the same, due or not
#   ios/phone.sh schedule     let the Mac renew it by itself (launchd)
#   ios/phone.sh unschedule   stop that
#   ios/phone.sh status       how long the signature lasts
#
# Xcode must be signed in to the account, and ios/Signing.local.xcconfig must
# name the team. Everything else is kept in $home, outside the repository: a
# renewal needs neither this checkout nor a build of it, and never installs
# code that `install` did not.
set -eu
export PATH=/usr/bin:/bin:/usr/sbin:/sbin

home="$HOME/Library/Application Support/torflix-phone"
agent=io.github.bugraeryilmaz.torflix.phone.renew
plist="$HOME/Library/LaunchAgents/$agent.plist"
profiles="$HOME/Library/Developer/Xcode/UserData/Provisioning Profiles"
# Renewed with this much left, so that several days of trying remain.
due=$((3 * 86400))
# Said aloud with this much left.
urgent=86400

say() { echo "$(date '+%F %T') $*"; }

# A value of a signing profile.
profile() { # file key
    security cms -D -i "$1" 2>/dev/null | plutil -extract "$2" raw -o - -
}

# Seconds the installed signature still lasts.
left() {
    [ -f "$home/installed.mobileprovision" ] || { echo 0 && return; }
    ends=$(profile "$home/installed.mobileprovision" ExpirationDate)
    echo $(($(date -juf '%Y-%m-%dT%H:%M:%SZ' "$ends" +%s) - $(date +%s)))
}

# The paired iPhone, by cable or on the same network.
find_phone() {
    xcrun devicectl list devices --json-output "$home/devices.json" >/dev/null 2>&1 || return 1
    python='import json, sys
for d in json.load(open(sys.argv[1]))["result"]["devices"]:
    h, c = d.get("hardwareProperties", {}), d.get("connectionProperties", {})
    if h.get("deviceType") == "iPhone" and h.get("reality") == "physical" and c.get("pairingState") == "paired":
        print(d["identifier"])'
    phones=$(xcrun python3 -I -c "$python" "$home/devices.json")
    rm -f "$home/devices.json"
    if [ -f "$home/phone" ]; then
        cat "$home/phone"
    elif [ "$(echo "$phones" | grep -c .)" = 1 ]; then
        echo "$phones"
    else
        echo "Connect one iPhone, and only one, by cable first." >&2
        return 1
    fi
}

export_app() {
    rm -rf "$home/export"
    xcodebuild -exportArchive -archivePath "$home/Torflix.xcarchive" \
        -exportOptionsPlist "$home/export.plist" -exportPath "$home/export" \
        -allowProvisioningUpdates >"$home/export.log" 2>&1
}

# Get a new profile from Apple. Exporting an archive does not do it with a free
# account: Xcode then asks for a certificate type, DEVELOPMENT_MANAGED, that
# Apple refuses. Building does, so build an empty app with the same identifier.
# It is only signed, never installed.
fetch_profile() {
    rm -rf "$home/profile"
    mkdir -p "$home/profile/Profile.xcodeproj"
    echo 'int main(void) { return 0; }' >"$home/profile/main.c"
    cat >"$home/profile/Profile.xcodeproj/project.pbxproj" <<'PROJECT'
// !$*UTF8*$!
{
    archiveVersion = 1;
    objectVersion = 56;
    objects = {
        A00000000000000000000001 = {isa = PBXProject; buildConfigurationList = A00000000000000000000002; compatibilityVersion = "Xcode 14.0"; mainGroup = A00000000000000000000004; targets = (A00000000000000000000007); };
        A00000000000000000000002 = {isa = XCConfigurationList; buildConfigurations = (A00000000000000000000003); };
        A00000000000000000000003 = {isa = XCBuildConfiguration; name = Release; buildSettings = {SDKROOT = iphoneos; }; };
        A00000000000000000000004 = {isa = PBXGroup; children = (A00000000000000000000005, A00000000000000000000006); sourceTree = "<group>"; };
        A00000000000000000000005 = {isa = PBXFileReference; lastKnownFileType = sourcecode.c.c; path = main.c; sourceTree = "<group>"; };
        A00000000000000000000006 = {isa = PBXFileReference; explicitFileType = wrapper.application; path = Profile.app; sourceTree = BUILT_PRODUCTS_DIR; };
        A00000000000000000000007 = {isa = PBXNativeTarget; name = Profile; productName = Profile; productReference = A00000000000000000000006; productType = "com.apple.product-type.application"; buildConfigurationList = A00000000000000000000008; buildPhases = (A0000000000000000000000A); buildRules = (); dependencies = (); };
        A00000000000000000000008 = {isa = XCConfigurationList; buildConfigurations = (A00000000000000000000009); };
        A00000000000000000000009 = {isa = XCBuildConfiguration; name = Release; buildSettings = {CODE_SIGN_STYLE = Automatic; GENERATE_INFOPLIST_FILE = YES; PRODUCT_NAME = Profile; }; };
        A0000000000000000000000A = {isa = PBXSourcesBuildPhase; files = (A0000000000000000000000B); };
        A0000000000000000000000B = {isa = PBXBuildFile; fileRef = A00000000000000000000005; };
    };
    rootObject = A00000000000000000000001;
}
PROJECT
    xcodebuild -project "$home/profile/Profile.xcodeproj" -scheme Profile -configuration Release \
        -destination 'generic/platform=iOS' -derivedDataPath "$home/profile/build" \
        -allowProvisioningUpdates PRODUCT_BUNDLE_IDENTIFIER="$bundle" \
        DEVELOPMENT_TEAM="$(plutil -extract teamID raw "$home/export.plist")" \
        build >"$home/profile.log" 2>&1 || return 1
    rm -rf "$home/profile"
}

# Sign the kept archive and install it. $1 says whether to ask Apple for a
# new profile first: Xcode goes on with the one it has while that is valid.
sign_and_install() {
    bundle=$(cat "$home/bundle")
    if [ "$1" = fresh ] && [ -d "$profiles" ]; then
        for file in "$profiles"/*.mobileprovision; do
            [ -f "$file" ] || continue
            name=$(profile "$file" Entitlements.application-identifier || true)
            case "$name" in *."$bundle") rm "$file" ;; esac
        done
    fi
    if [ "$1" = fresh ] && ! fetch_profile; then
        say "Apple gave no new profile:"
        grep 'error:' "$home/profile.log" | sort -u | head -5
        return 1
    fi
    if ! export_app; then
        say "Signing failed:"
        grep -i 'error' "$home/export.log" | head -5
        return 1
    fi
    ditto -xk "$home/export/Torflix.ipa" "$home/export/unpacked"
    app="$home/export/unpacked/Payload/Torflix.app"
    if ! xcrun devicectl device install app --timeout 300 \
        --device "$(cat "$home/phone")" "$app" >"$home/install.log" 2>&1; then
        say "The iPhone did not take the app. Is it near, on and unlocked?"
        grep -i 'error' "$home/install.log" | head -3
        return 1
    fi
    cp "$app/embedded.mobileprovision" "$home/installed.mobileprovision"
    rm -rf "$home/export"
    say "Installed. The signature lasts until $(profile "$home/installed.mobileprovision" ExpirationDate)."
}

install() {
    cd "$(dirname "$0")"
    [ -f Signing.local.xcconfig ] || { echo "See Torflix.xcconfig: who signs the app?" >&2 && exit 1; }
    mkdir -p "$home"
    chmod 700 "$home"
    phone=$(find_phone)
    echo "$phone" >"$home/phone"
    settings=$(xcodebuild -project Torflix.xcodeproj -target Torflix -configuration Release -showBuildSettings 2>/dev/null)
    setting() { echo "$settings" | sed -n "s/^ *$1 = //p" | head -1; }
    team=$(setting DEVELOPMENT_TEAM)
    setting PRODUCT_BUNDLE_IDENTIFIER >"$home/bundle"
    rm -f "$home/export.plist"
    plutil -create xml1 "$home/export.plist"
    plutil -insert method -string debugging "$home/export.plist"
    plutil -insert signingStyle -string automatic "$home/export.plist"
    plutil -insert teamID -string "$team" "$home/export.plist"

    rm -rf "$home/new.xcarchive"
    if ! xcodebuild -project Torflix.xcodeproj -scheme Torflix -configuration Release \
        -destination 'generic/platform=iOS' -derivedDataPath build/xcode \
        -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
        -archivePath "$home/new.xcarchive" archive >build/archive.log 2>&1; then
        grep -E 'error:' build/archive.log | sort -u >&2
        exit 1
    fi
    rm -rf "$home/Torflix.xcarchive"
    mv "$home/new.xcarchive" "$home/Torflix.xcarchive"
    sign_and_install kept
}

renew() {
    [ -d "$home/Torflix.xcarchive" ] || { echo "Install it first." >&2 && exit 1; }
    seconds=$(left)
    if [ "${1:-}" != now ] && [ "$seconds" -gt "$due" ]; then
        return
    fi
    if sign_and_install fresh; then
        return
    fi
    # Once a day at most.
    today=$(date +%F)
    if [ "$seconds" -lt "$urgent" ] && [ "$(cat "$home/told" 2>/dev/null)" != "$today" ]; then
        echo "$today" >"$home/told"
        osascript -e 'display notification "Unlock the iPhone near this Mac, on the same Wi-Fi." with title "Torflix on the iPhone is about to expire"' || true
    fi
    return 1
}

schedule() {
    mkdir -p "$home" "$(dirname "$plist")"
    cp "$0" "$home/phone.sh"
    rm -f "$plist"
    plutil -create xml1 "$plist"
    plutil -insert Label -string "$agent" "$plist"
    plutil -insert ProgramArguments -json '["/bin/sh"]' "$plist"
    plutil -insert ProgramArguments.1 -string "$home/phone.sh" "$plist"
    plutil -insert ProgramArguments.2 -string renew "$plist"
    # A look at a date each hour; signing only when it is due.
    plutil -insert StartInterval -integer 3600 "$plist"
    plutil -insert RunAtLoad -bool true "$plist"
    plutil -insert ProcessType -string Background "$plist"
    plutil -insert StandardOutPath -string "$home/renew.log" "$plist"
    plutil -insert StandardErrorPath -string "$home/renew.log" "$plist"
    launchctl bootout "gui/$(id -u)/$agent" 2>/dev/null || true
    launchctl bootstrap "gui/$(id -u)" "$plist"
    echo "This Mac looks every hour while it is awake. What it did is in $home/renew.log."
}

case "${1:-}" in
install) install ;;
renew) renew "${2:-}" ;;
schedule) schedule ;;
unschedule)
    launchctl bootout "gui/$(id -u)/$agent" 2>/dev/null || true
    rm -f "$plist"
    ;;
status) echo "The signature lasts $(($(left) / 3600)) more hours." ;;
*) sed -n '2,/^set -eu/s/^# \{0,1\}//p' "$0" && exit 2 ;;
esac
