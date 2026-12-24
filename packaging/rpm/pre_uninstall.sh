# $1 = 0: removal, not upgrade. Drop the children's DNS redirect too, or it would
# point at a resolver that's no longer there and they'd have no DNS at all.
if [ "$1" -eq 0 ]; then
    systemctl disable --now hearthd hearth-dns 2>/dev/null || :
    nft delete table inet hearth 2>/dev/null || :
    # Browser policies from `hearthd setup`: ours removed, Firefox's file put back as it was.
    rm -f /etc/opt/chrome/policies/managed/hearth.json /etc/chromium/policies/managed/hearth.json \
        /etc/chromium-browser/policies/managed/hearth.json /etc/brave/policies/managed/hearth.json \
        /etc/opt/edge/policies/managed/hearth.json
    [ ! -f /etc/firefox/policies/policies.json.hearth-backup ] || \
        mv /etc/firefox/policies/policies.json.hearth-backup /etc/firefox/policies/policies.json || :
    # The same for Flatpak browsers (their own policy folders under /var/lib/flatpak).
    rm -rf /var/lib/flatpak/extension/org.chromium.Chromium.Extension.hearth
    for f in /var/lib/flatpak/extension/org.mozilla.firefox.systemconfig/*/stable/policies/policies.json.hearth-backup; do
        [ ! -f "$f" ] || mv "$f" "${f%.hearth-backup}" || :
    done
    # Where authselect manages nsswitch.conf, setup selected custom/hearth instead: back to
    # the profile and features it was copied from.
    if [ -f /etc/authselect/custom/hearth/hearth-from ]; then
        authselect select $(cat /etc/authselect/custom/hearth/hearth-from) --force >/dev/null 2>&1 || :
        rm -rf /etc/authselect/custom/hearth
    fi
    # nsswitch.conf as it was before setup took `resolve` out of its hosts line.
    [ ! -f /etc/nsswitch.conf.hearth-backup ] || \
        mv /etc/nsswitch.conf.hearth-backup /etc/nsswitch.conf || :
fi
