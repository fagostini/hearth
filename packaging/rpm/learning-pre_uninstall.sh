# $1 = 0: removal, not upgrade.
if [ "$1" -eq 0 ]; then
    systemctl disable --now hearth-learning 2>/dev/null || :
fi
