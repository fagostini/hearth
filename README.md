<p align="center">
  <img src="docs/icon.svg" width="112" alt="Hearth icon">
</p>

<h1 align="center">Hearth</h1>

<p align="center">
  Parental controls for Linux family PCs, with a parent app for your phone.
</p>

<p align="center">
  <a href="https://github.com/fagostini/hearth/releases/latest"><img src="https://img.shields.io/github/v/release/fagostini/hearth" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/fagostini/hearth" alt="License: GPL-3.0"></a>
  <img src="https://img.shields.io/badge/PC-Linux-informational" alt="PC: Linux">
  <img src="https://img.shields.io/badge/app-Android-3DDC84" alt="App: Android">
</p>

<p align="center">
  <img src="app/test/goldens/today.png" width="200" alt="Today: each child's time left and a pending request">
  <img src="app/test/goldens/request.png" width="200" alt="A child asks for more time">
  <img src="app/test/goldens/week.png" width="200" alt="Week: 7-day history and top apps">
  <img src="app/test/goldens/rules.png" width="200" alt="Rules: daily limits, allowed hours, per-app limits">
</p>

## Features

- **Screen time:** a daily limit and allowed hours per child (for school days and weekends, or different for each weekday), counted only while the child is actually using the PC (idle time doesn't count). When time runs out the session locks and the apps pause (frozen, nothing lost) until there is time again; with `on_limit = "logout"`, or on desktops that don't run apps in their own units, it logs out instead.
- **Per-app limits:** minutes per day for single apps (native, Flatpak and Snap), or block an app entirely. The parent app lists the apps installed on the PC to pick from.
- **Web filtering:** SafeSearch and blocked sites per child, through a built-in DNS resolver that applies only to that child's account.
- **Asking for more time:** the child asks from the PC; the parent gets a notification on their phone and answers with one tap.
- **Teen mode:** per child, the daily time and app limits only warn: the teen sets their own daily goal ("My screen time" → Set my goal) and gets one note when they reach it. Allowed hours and a parent's lock still apply, and the parent app shows totals only: no apps, site names or tamper alerts.
- **Home network (optional `hearth-network` package):** the PC answers DNS for the home network, so a console, TV or school laptop (by MAC address) gets a child's web rules and a bedtime when its internet stops. Point your router's DHCP DNS server at the PC and let port 53 in through its firewall. DNS only: a device with its own DNS server set, or using IPv6 DNS, gets around it, and the PC can't stop that because the traffic never passes through it. Close it on the router: block outgoing DNS (ports 53 and 853) from everything except the PC, and turn off the router's IPv6 DNS announcement, where the router can.
- **Tutor (optional `hearth-tutor` package, needs [Ollama](https://ollama.com) on the PC):** a tutor on a local model, limited to the topics a parent sets per child. It explains step by step and asks back instead of giving answers; parents read every question and answer on the phone, and get a notification when a question looks worrying or off topic. Children open it as "Ask the tutor". The model is `qwen2.5:7b` (about 5 GB of memory while answering; get it with `ollama pull qwen2.5:7b`). On a PC with less than 8 GB, set `HEARTH_TUTOR_MODEL=llama3.2` in the service: it is smaller but makes more mistakes, maths included, and sometimes gives the final answer despite being told not to (3 times in 10 homework questions in testing). Any model can be wrong. It doesn't grade or assess children.
- **AI chat oversight:** Today shows which AI chat services (ChatGPT, Character.AI, Gemini and others) each child used — names only, never what was said; the "AI chatbots" web category blocks them.
- **Parent app (Android, and Linux desktop):** today's usage, a 7-day history, rules and requests, live from the PC. On a Linux desktop it pairs by typing the code that `hearthd setup` shows, and notifies while it's running (no wake-ups while closed).

> [!NOTE]
> Early release (0.3). Packages are install-tested on Ubuntu 24.04, Fedora and Arch; the desktop side on Ubuntu 24.04 (GNOME, and KDE Plasma in 0.1) and with an Android phone. What still needs real hardware is listed in [docs/testing-todo.md](docs/testing-todo.md).

## Install

Download the `.deb` (Ubuntu/Debian), `.rpm` (Fedora) and the parent app `.apk` from the [latest release](https://github.com/fagostini/hearth/releases/latest). Arch users can build from `packaging/aur/PKGBUILD`, or build everything from source (see [Build](#build)). Then:

```sh
sudo apt install ./hearth_0.3.0-1_amd64.deb     # or: sudo dnf install ./hearth-0.3.0-1.x86_64.rpm
sudo hearthd setup
```

`hearthd setup` asks which accounts belong to children (or creates them), sets their first rules, turns on web filtering, starts Hearth and shows a QR code for the parent app. Per child it also offers to lock down the desktop: terminals are blocked, and the child can't install Flatpak apps of their own (that part needs GNOME Parental Controls, the `malcontent` package). Install the `.apk` on your phone and scan the code.

Setting up a PC just for the children (a refurbished laptop, say)? `sudo hearthd setup --kid-pc` also installs GCompris, Tux Paint and KTouch from Flathub, keeps them open when time is up, and turns off GNOME Parental Controls' own screen time limits so the two don't fight.

> [!IMPORTANT]
> Children's accounts must not be administrators.

## How it works

| Part | Runs as | Does |
|---|---|---|
| `hearthd` | root, systemd service | Rules, time accounting, enforcement through logind, per-app limits through systemd cgroups, nftables rules for DNS |
| `hearth-dns` | systemd `DynamicUser` | One DNS port per child: SafeSearch, blocklists |
| `hearth-agent` | each child's session | Notifications ("5 minutes left"), "ask for more time" |
| Parent app | phone (Flutter + Rust) | Talks to `hearthd` end to end encrypted |
| Hearth Kid ([kid/](kid/)) | the child's Android phone (Kotlin + Rust) | Reports time per app, enforces the child's phone app limits and allowed hours; optionally device owner, so it can't be removed |

The PC and the phone pair once with a QR code. After that they exchange messages through an [ntfy](https://ntfy.sh) relay (ntfy.sh by default, or your own). Messages are encrypted end to end (X25519 + XChaCha20-Poly1305), so the relay sees only sealed envelopes, never names, times or requests. Notifications reach a closed app through [UnifiedPush](https://unifiedpush.org) (for example the ntfy app); the app also checks hourly in the background, and you can pull down on Today to refresh.

Web filtering works through DNS, so setup also turns off browsers' own encrypted DNS ("secure DNS") in Firefox and Chrome-based browsers. Set up before this existed? Run `sudo hearthd browser-policies`. Firefox and Chromium from Flathub are covered too; Brave's and Chrome's Flatpaks have no place for such a policy, so there Hearth only blocks the well-known secure DNS servers.

Lost a phone? `sudo hearthd phones` lists the paired ones; `sudo hearthd unpair <key>` removes one, after which it can neither see nor change anything on the PC. The PC then moves to a new relay address and tells the remaining phones, so the removed phone can't post there either (phones still on app 0.3 or older stay on the old address).

Phone not at hand, or the relay down? At the PC, as a parent: `sudo hearthd grant <child> <minutes>` gives extra time today, `sudo hearthd lock <child>` / `unlock <child>` locks or frees today. `sudo hearthd pin` sets a parent PIN (4-12 digits): typed in the child's "My screen time" window, it gives more time there without the phone. Five wrong guesses block it for 15 minutes, and every use is reported to the paired phones.

Your data: everything Hearth keeps is on this PC, nowhere else (the relay only passes on encrypted messages it can't read). `sudo hearthd export > hearth-export.json` writes all of it as JSON: the config, every database table (usage, rules, extra time, locks, the audit list, learned programs), the paired phones and today's blocked sites. The parent PIN appears only as "set". To delete everything, remove the package with purge (`sudo apt purge hearth`), or by hand: stop `hearthd` and `hearth-dns`, then `sudo rm -rf /etc/hearth /var/lib/hearth /var/lib/private/hearth-dns`. On the phone, uninstalling the app deletes its copy.

Each child needs their own Linux account, without admin rights.

## Build

Requirements: Rust (edition 2024), and for the app Flutter and the Android SDK.

```sh
cargo build --release -p hearthd -p hearth-agent
cargo deb -p hearthd --no-build             # .deb  (cargo install cargo-deb)
cargo generate-rpm -p crates/hearthd        # .rpm  (cargo install cargo-generate-rpm)
cd app && flutter build apk                 # parent app
cd app && flutter build linux --release     # parent app for a Linux desktop (needs GTK 3 and libsecret dev files)
```

`data/` has the systemd units, D-Bus policy, autostart entry and an example `hearthd.toml`.

## License

[GPL-3.0](LICENSE).
