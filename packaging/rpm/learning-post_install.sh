# The module's system user before its unit starts; then its D-Bus policy and unit.
systemd-sysusers hearth-learning.conf 2>/dev/null || :
systemctl daemon-reload 2>/dev/null || :
systemctl reload dbus 2>/dev/null || :
if [ "$1" -eq 1 ]; then
    systemctl enable --now hearth-learning 2>/dev/null || :
else
    systemctl try-restart hearth-learning 2>/dev/null || :
fi
