import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/painting.dart';
import 'package:flutter/widgets.dart' show AppLifecycleListener, AppLifecycleState, WidgetsBinding;
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:path_provider/path_provider.dart';

import 'model.dart';
import 'modules.dart';
import 'src/rust/api.dart' as rust;

/// Live state from the paired PC. Until a phone is paired, or before the first status
/// arrives, the screens fall back to demo data (and say so).
class Hub extends ChangeNotifier {
  Hub(this.statePath, this.stateKey);

  /// Pairing file in the app's private storage, encrypted with [stateKey].
  final String statePath;

  /// 32 random bytes kept in the platform keystore (Android Keystore, iOS Keychain,
  /// libsecret on Linux), so a copy of the app's files alone can't impersonate the phone.
  /// Empty until the first pairing creates it (see [pair]).
  Uint8List stateKey;

  static const _store = FlutterSecureStorage(aOptions: AndroidOptions(resetOnError: false));

  /// Every paired PC (pairing.bin, pairing-2.bin, ...); the first is there even unpaired.
  static Future<List<Hub>> openAll() async {
    final first = await open();
    final dir = File(first.statePath).parent;
    final more = dir.listSync().map((f) => f.path).where((p) => RegExp(r'/pairing-\d+\.bin$').hasMatch(p)).toList()
      ..sort((a, b) => a.length != b.length ? a.length - b.length : a.compareTo(b));
    return [first, for (final p in more) await _openAt(p, first.stateKey)];
  }

  /// A Hub for one more PC (not paired yet): pair it, then add it to [hubs].
  static Future<Hub> another(List<Hub> hubs) async {
    final dir = File(hubs.first.statePath).parent.path;
    var n = 2;
    while (hubs.any((h) => h.statePath == '$dir/pairing-$n.bin') || File('$dir/pairing-$n.bin').existsSync()) {
      n++;
    }
    return _openAt('$dir/pairing-$n.bin', hubs.first.stateKey);
  }

  static Future<Hub> open() async {
    final dir = await getApplicationSupportDirectory();
    // resetOnError (default true) would silently wipe the key on one failed keystore
    // read, unpairing the phone. Throw instead; retry once.
    const store = _store;
    String? key;
    try {
      key = await store.read(key: 'pairing_key');
    } catch (e) {
      debugPrint('hearth: key read failed ($e), retrying');
      await Future<void>.delayed(const Duration(milliseconds: 500));
      key = await store.read(key: 'pairing_key');
    }
    if (key == null) {
      // No key: any pairing file is unreadable, so start clean rather than half-paired.
      final old = File('${dir.path}/pairing.bin');
      if (old.existsSync()) {
        debugPrint('hearth: pairing key missing, removing unreadable pairing');
        old.deleteSync();
      }
    }
    // No key is made here: a push can start a hidden engine alongside the app, and two
    // engines each making one would race (the pairing used one, storage kept the other).
    return _openAt('${dir.path}/pairing.bin', key == null ? Uint8List(0) : base64Decode(key));
  }

  /// Every PC's pairing file uses the same keystore key.
  static Future<Hub> _openAt(String path, Uint8List key) async {
    final hub = Hub(path, key);
    await hub._loadCache();
    // Listen to the relay only while on screen. A push to a closed app starts a hidden
    // engine in the same process; if it listened too, it would take each message first
    // and the visible app would drop it as already seen (they share the replay record).
    // Hidden engines handle the push itself (Push._onMessage) and nothing else.
    void maybeStart(AppLifecycleState? s) {
      // Also when already listening: re-ask (hours-old rings would look live) and reopen the
      // relay stream in case it went half-open while the phone slept.
      if (s == AppLifecycleState.resumed && hub.paired) hub.start();
    }

    maybeStart(WidgetsBinding.instance.lifecycleState);
    // Desktop has no hidden push engines (see above), and its window may start unfocused.
    if (!Platform.isAndroid && !Platform.isIOS && hub.paired) hub.start();
    hub._lifecycle = AppLifecycleListener(onStateChange: maybeStart);
    return hub;
  }

  bool get paired => stateKey.isNotEmpty && rust.isPaired(statePath: statePath, stateKey: stateKey);

  List<Child>? children; // null = no status yet
  final Map<String, rust.Rules> rules = {}; // by Linux username
  final Map<String, rust.ChildHistory> history = {};

  /// Desktop apps on the PC per child (protocol 12), asked for when adding an app limit.
  /// [installedDone]: the PC's whole answer has arrived.
  final Map<String, List<rust.Game>> installed = {};
  final Set<String> installedDone = {};

  Future<void> requestApps(String user) {
    installedDone.remove(user);
    return rust.requestApps(statePath: statePath, stateKey: stateKey, user: user);
  }

  /// The PC's protocol version and modules, from its Hello. 1 until it answers (an older
  /// PC never does). Features newer than protocol 1 check this before sending.
  int pcProto = 1;
  List<String> pcCaps = const [];

  /// Modules the parent turned on (ids), kept in modules.json beside the pairing file.
  /// Not secret: it only says which features are switched on.
  late final Set<String> enabledModules = _readModules();

  /// The first PC's file keeps its old name (modules.json); further PCs get their own.
  File get _modulesFile => File(_first ? '${File(statePath).parent.path}/modules.json' : '$statePath.modules.json');

  /// The first PC paired (pairing.bin); further ones are pairing-2.bin, pairing-3.bin, ...
  bool get _first => statePath.endsWith('/pairing.bin');

  /// What the parent calls this PC ("Family PC" until renamed), kept beside its pairing file.
  String get name {
    try {
      final n = File('$statePath.name').readAsStringSync().trim();
      if (n.isNotEmpty) return n;
    } catch (_) {}
    return _first ? 'Family PC' : 'PC ${RegExp(r'pairing-(\d+)\.bin$').firstMatch(statePath)?.group(1) ?? ''}'.trim();
  }

  void rename(String n) {
    try {
      File('$statePath.name').writeAsStringSync(n.trim().length > 30 ? n.trim().substring(0, 30) : n.trim());
    } catch (e) {
      debugPrint('hearth: name not saved: $e');
    }
    notifyListeners();
  }

  /// Which PC was on screen last, kept beside the pairing files (not secret).
  static File _lastFile(String anyPath) => File('${File(anyPath).parent.path}/last-pc');

  void remember() {
    try {
      _lastFile(statePath).writeAsStringSync(statePath.split('/').last);
    } catch (e) {
      debugPrint('hearth: last PC not saved: $e');
    }
  }

  /// The PC on screen when the app was last used, or the first.
  static Hub remembered(List<Hub> hubs) {
    try {
      final name = _lastFile(hubs.first.statePath).readAsStringSync().trim();
      return hubs.firstWhere((h) => h.statePath.endsWith('/$name'), orElse: () => hubs.first);
    } catch (_) {
      return hubs.first;
    }
  }

  /// Unpair this PC on the phone: its pairing, cache, name and module choices go.
  /// ponytail: the PC still lists this phone until `hearthd unpair` there.
  void forget() {
    dispose();
    for (final f in [statePath, '$statePath.cache', '$statePath.name', _modulesFile.path]) {
      try {
        File(f).deleteSync();
      } catch (_) {}
    }
  }

  Set<String> _readModules() {
    try {
      return {for (final id in jsonDecode(_modulesFile.readAsStringSync()) as List) id as String};
    } catch (_) {
      return {}; // none yet, or unreadable: all off
    }
  }

  /// The PC has it (Hello lists its cap).
  bool moduleAvailable(HearthModule m) => pcCaps.contains(m.cap);

  /// On: available and turned on. Everything a module shows or sends checks this.
  bool moduleOn(HearthModule m) => moduleAvailable(m) && enabledModules.contains(m.id);

  void setModule(HearthModule m, bool on) {
    on ? enabledModules.add(m.id) : enabledModules.remove(m.id);
    try {
      _modulesFile.writeAsStringSync(jsonEncode(enabledModules.toList()..sort()));
    } catch (e) {
      debugPrint('hearth: modules not saved: $e');
    }
    notifyListeners();
  }

  Future<void> sendModule(HearthModule m, int v, Object? payload) =>
      rust.sendModule(statePath: statePath, stateKey: stateKey, id: m.id, v: v, payload: jsonEncode(payload));

  /// A message from the PC for the parent (e.g. a refused rule change). Shown once.
  String? notice;

  /// Tamper alerts from the PC, newest first. Kept until dismissed or the app restarts.
  /// ponytail: memory only; the audit list (G6) will keep them on the PC.
  final List<Alert> alerts = [];

  /// Parent actions on the PC, newest first (protocol 8). [news]: ones done on another
  /// phone or at the PC since the app started, for a notification.
  List<rust.AuditItem> audit = [];
  final List<rust.AuditItem> news = [];

  Future<void> requestAudit() => rust.requestAudit(statePath: statePath, stateKey: stateKey);

  void dismissAlert(Alert a) {
    alerts.remove(a);
    notifyListeners();
  }

  final List<TimeRequest> requests = [];
  String? problem;
  StreamSubscription<rust.Msg>? _sub;
  AppLifecycleListener? _lifecycle;
  Timer? _tick;

  bool get live => children != null;

  DateTime _started = DateTime.now();

  void start() {
    _started = DateTime.now();
    Timer(_grace, notifyListeners); // show "offline" if the PC still hasn't answered
    // Redraw once a minute even when the PC is silent: the clock and "Last update" move on.
    _tick ??= Timer.periodic(const Duration(minutes: 1), (_) => notifyListeners());
    debugPrint('hearth: listening');
    _sub?.cancel();
    _sub = rust
        .listen(statePath: statePath, stateKey: stateKey)
        .listen(
          _on,
          onError: (Object e) {
            problem = '$e';
            notifyListeners();
          },
        );
    // Ask for everything right away (the PC only sends on changes otherwise).
    // Hello first, with the modules this app knows, so the PC knows what it may send.
    final caps = [for (final m in modules) m.cap];
    Future<void> hello({required String statePath, required List<int> stateKey}) =>
        rust.hello(statePath: statePath, stateKey: stateKey, caps: caps);
    for (final ask in [hello, rust.requestStatus, rust.requestRules, rust.requestHistory]) {
      ask(statePath: statePath, stateKey: stateKey).catchError((Object e) {
        problem = '$e';
        notifyListeners();
      });
    }
  }

  /// Redraw after something outside the hub changed (e.g. push became available).
  void touch() => notifyListeners();

  /// A message that arrived some other way (push) goes through the same handling.
  void deliver(rust.Msg m) => _on(m);

  /// Messages the PC sent since the app last heard from the relay.
  Future<List<rust.Msg>> poll() => rust.poll(statePath: statePath, stateKey: stateKey);

  /// Pull-to-refresh: ask the PC for everything and wait (up to 10 s) for its status.
  /// Also restarts the relay listener in case it stalled. False if the PC didn't answer.
  Future<bool> refresh() async {
    if (!paired) return false;
    final got = Completer<bool>();
    void onChange() {
      if (!got.isCompleted && live && _statusAt.isAfter(_asked)) got.complete(true);
    }

    _asked = DateTime.now();
    addListener(onChange);
    try {
      start();
      return await got.future.timeout(const Duration(seconds: 10), onTimeout: () => false);
    } finally {
      removeListener(onChange);
    }
  }

  /// Show the PC's last known state at once (and its age, via [staleSince]) instead of an
  /// empty screen until the PC answers, or forever while it's off.
  Future<void> _loadCache() async {
    if (!paired) return;
    try {
      final c = await rust.cached(statePath: statePath, stateKey: stateKey);
      for (final m in c.msgs) {
        _on(m);
      }
      if (c.at > 0) _statusAt = DateTime.fromMillisecondsSinceEpoch(c.at * 1000);
      notifyListeners();
    } catch (e) {
      debugPrint('hearth: no cached state: $e');
    }
  }

  DateTime _asked = DateTime.now();
  DateTime _statusAt = DateTime.fromMillisecondsSinceEpoch(0);

  /// When the PC last reported, if that's more than a few minutes ago (else null: fresh).
  /// Not in the first seconds after (re)starting: the PC's answer is still on its way, and
  /// "offline" would flash on every reopen.
  DateTime? get staleSince {
    final now = DateTime.now();
    if (!live || now.difference(_statusAt) <= const Duration(minutes: 3)) return null;
    return now.difference(_started) < _grace ? null : _statusAt;
  }

  static const _grace = Duration(seconds: 15);

  Future<rust.Msg?> openPush(List<int> content) =>
      rust.openPush(statePath: statePath, stateKey: stateKey, payload: Uint8List.fromList(content));

  /// Tell the PC where to send wake-ups (null = stop).
  Future<void> setPush(String? endpoint) async {
    if (!paired) return;
    try {
      await rust.setPush(statePath: statePath, stateKey: stateKey, endpoint: endpoint);
    } catch (e) {
      // Offline: UnifiedPush hands the endpoint over again on the next start, and we retry then.
      debugPrint('hearth: push endpoint not sent: $e');
    }
  }

  /// The last status's children, to redraw the cards when rules arrive.
  List<rust.Kid> _kids = const [];

  void _on(rust.Msg m) {
    switch (m) {
      case rust.Msg_Status(:final children):
        if (this.children == null) {
          debugPrint('hearth: first status after ${DateTime.now().difference(_started).inMilliseconds} ms');
        }
        _statusUsers = [for (final k in children) k.user];
        _kids = children;
        this.children = [for (final k in children) _child(paletteFor(k.user), k, rule: rules[k.user])];
        _statusAt = DateTime.now();
        problem = null;
        // Keep open requests in step: today's usage and lock state, and drop yesterday's (the PC
        // forgets unanswered requests at midnight).
        requests
          ..removeWhere((r) => !_fromToday(r.id))
          ..setAll(0, [
            for (final r in requests)
              TimeRequest(
                id: r.id,
                child: this.children!.where((c) => c.user == r.child.user).firstOrNull ?? r.child,
                minutes: r.minutes,
                reason: r.reason,
                lockedAt: r.lockedAt,
                bedtime: r.bedtime,
              ),
          ]);
      case rust.Msg_Request(:final id, :final user, :final minutes, :final reason):
        problem = null;
        if (!_fromToday(id)) break;
        final kid =
            children?.where((c) => c.user == user).firstOrNull ?? _child(paletteFor(user), null, name: user);
        requests.removeWhere((r) => r.id == id);
        requests.insert(
          0,
          TimeRequest(id: id, child: kid, minutes: minutes, reason: reason, lockedAt: '', bedtime: ''),
        );
      case rust.Msg_History(:final children):
        problem = null;
        for (final h in children) {
          history[h.user] = h;
        }
      case rust.Msg_Rules(:final children):
        problem = null;
        for (final r in children) {
          rules[r.user] = r;
          unconfirmed.remove(r.user);
          r.name.isEmpty ? _names.remove(r.user) : _names[r.user] = r.name;
        }
        // The cards show the day's allowance from the rules (see _child).
        if (this.children != null) {
          this.children = [for (final k in _kids) _child(paletteFor(k.user), k, rule: rules[k.user])];
        }
      case rust.Msg_Notice(:final text):
        notice = text;
      case rust.Msg_Alert(:final user, :final kind, :final app):
        final a = Alert(user, kind, app, DateTime.now());
        alerts
          ..removeWhere((x) => x.id == a.id)
          ..insert(0, a);
        if (alerts.length > 20) alerts.removeLast();
      case rust.Msg_Audit(:final entries, :final fresh):
        if (fresh) {
          audit = [...entries, ...audit];
          news.addAll(entries);
        } else {
          audit = entries;
        }
      case rust.Msg_Apps(:final user, part_: final part, :final more, :final apps):
        installed[user] = [...(part == 0 ? const <rust.Game>[] : installed[user] ?? const <rust.Game>[]), ...apps];
        if (!more) installedDone.add(user);
      case rust.Msg_Hello(:final proto, :final caps):
        pcProto = proto;
        pcCaps = caps;
      case rust.Msg_Module(:final id, :final v, :final payload):
        final m = modules.where((m) => m.id == id).firstOrNull;
        if (m != null && moduleOn(m)) {
          m.onMessage?.call(this, v, jsonDecode(payload));
        } else {
          debugPrint('hearth: message for module $id dropped (unknown or off)');
        }
      case rust.Msg_Online():
        problem = null;
      case rust.Msg_Problem(:final text):
        problem = text;
    }
    notifyListeners();
  }

  /// ponytail: fixed name; a "name this phone" field when there are settings.
  /// [name] tells phones apart on the PC (`hearthd phones`); trimmed, at most 40 characters.
  Future<void> pair(String code, {String name = "Parent's phone"}) async {
    var phoneName = name.trim();
    if (phoneName.isEmpty) phoneName = "Parent's phone";
    if (phoneName.length > 40) phoneName = phoneName.substring(0, 40);
    if (stateKey.isEmpty) {
      // Only the visible app pairs, so this is the one place a key is made.
      final r = Random.secure();
      final k = Uint8List.fromList(List.generate(32, (_) => r.nextInt(256)));
      await _store.write(key: 'pairing_key', value: base64Encode(k));
      stateKey = k;
    }
    await rust.pair(statePath: statePath, stateKey: stateKey, qr: code, phoneName: phoneName);
    // Possibly a different PC: nothing from the old one may linger.
    rust.forgetCache(statePath: statePath);
    children = null;
    rules.clear();
    history.clear();
    requests.clear();
    unconfirmed.clear();
    _statusUsers = [];
    pcProto = 1;
    pcCaps = const [];
    start();
    notifyListeners();
  }

  Future<void> refreshHistory() => rust.requestHistory(statePath: statePath, stateKey: stateKey);

  /// Send a child's new rules. The PC answers with the rules in force (or a notice).
  /// Children whose rule change was sent but the PC hasn't answered with its rules yet.
  final Set<String> unconfirmed = {};

  Future<void> saveRules(rust.Rules r) async {
    final old = rules[r.user];
    unconfirmed.add(r.user);
    rules[r.user] = r;
    notifyListeners();
    try {
      await rust.setRules(statePath: statePath, stateKey: stateKey, rules: r);
    } catch (_) {
      if (old != null) rules[r.user] = old; // show what the PC really has
      unconfirmed.remove(r.user);
      notifyListeners();
      rethrow;
    }
  }

  List<String> _statusUsers = [];

  /// Colour set for a child, the same on every screen: by position in the PC's list (rules
  /// and status come in the same order; whichever arrived first).
  (Color, Color, Color) paletteFor(String user) {
    final i = (rules.isNotEmpty ? rules.keys.toList() : _statusUsers).indexOf(user);
    return palette[(i < 0 ? 0 : i) % palette.length];
  }

  /// Answer a request; removes it from the list once sent.
  /// The PC takes Lock and Grant (protocol 3).
  bool get canAct => pcProto >= 3;

  Future<void> lock(Child c, bool on) => rust.lock(statePath: statePath, stateKey: stateKey, user: c.user, on_: on);

  Future<void> grant(Child c, int minutes) =>
      rust.grant(statePath: statePath, stateKey: stateKey, user: c.user, minutes: minutes);

  Future<void> answer(TimeRequest r, {required bool approve, required int minutes}) async {
    await rust.answer(statePath: statePath, stateKey: stateKey, id: r.id, approve: approve, minutes: minutes);
    requests.removeWhere((x) => x.id == r.id);
    notifyListeners();
  }

  @override
  void dispose() {
    _sub?.cancel();
    _tick?.cancel();
    _lifecycle?.dispose();
    super.dispose();
  }

  /// Request ids are "uid-unixtime" (hearthd); unparseable ones are kept.
  static bool _fromToday(String id) {
    final secs = int.tryParse(id.split('-').last);
    if (secs == null) return true;
    final at = DateTime.fromMillisecondsSinceEpoch(secs * 1000), now = DateTime.now();
    return at.year == now.year && at.month == now.month && at.day == now.day;
  }

  static Child _child((Color, Color, Color) p, rust.Kid? k, {String? name, rust.Rules? rule}) {
    final used = (k?.usedS.toInt() ?? 0) ~/ 60;
    final leftS = k?.leftS.toInt() ?? -1;
    // leftS < 0: the PC has no rule for this child yet. A limit of 0 is "no time at all".
    final unlimited = leftS < 0;
    // Outside allowed hours or locked by a parent, nothing is left, but the day's allowance
    // still is what it is ("0 min of 1 h 45", not "0 min of 0 min").
    // ponytail: the day's rule only; extra time not added.
    final weekday = DateTime.now().weekday;
    final day = rule == null
        ? 0
        : rule.days.length == 7
        ? rule.days[weekday - 1].minutes
        : (weekday >= DateTime.saturday ? rule.weekendMinutes : rule.schoolMinutes);
    final limit = unlimited ? 0 : max(used + (leftS + 59) ~/ 60, (k?.hours ?? false) || (k?.parent ?? false) ? day : 0);
    final over = k?.over ?? false;
    final parent = k?.parent ?? false;
    return Child(
      user: k?.user ?? name ?? '',
      parentLock: parent,
      blocked: k?.blocked ?? const [],
      blockedN: k?.blockedN ?? 0,
      teen: k?.teen ?? false,
      ai: k?.ai ?? const [],
      name: _display(k?.user ?? name ?? '?'),
      color: p.$1,
      tint: p.$2,
      ink: p.$3,
      usedMin: used,
      limitMin: limit,
      locked: over,
      note: k?.teen == true
          ? '${hm(used)} used today'
          : (unlimited ? '${hm(used)} used · no limit' : '${hm(used)} of ${hm(limit)} used'),
      // Older PCs don't say why: plain "Locked" then.
      pill: over
          ? (parent
                ? 'Locked by a parent'
                : k?.allowed == true
                ? 'Allowed apps only'
                : k?.hours == true
                ? 'Outside allowed hours'
                : (k == null ? 'Locked' : 'Limit reached'))
          : (k?.teen == true ? 'Teen mode' : (unlimited ? 'No limit' : '${hm(limit - used)} left')),
    );
  }

  /// The name the parents gave the child (Rules, kept on the PC); else the Linux username
  /// with a capital ("mia" -> "Mia").
  /// ponytail: one table for every paired PC, so each screen finds a name without its hub;
  /// the same account named differently on two PCs shows the name that arrived last.
  static final Map<String, String> _names = {};
  static String display(String user) => _display(user);
  static String _display(String user) =>
      _names[user] ?? (user.isEmpty ? user : user[0].toUpperCase() + user.substring(1));

  /// Signature colours per child, in order: (colour, tint, ink on tint).
  static const palette = [
    (Color(0xFFE8622C), Color(0xFFFBE9E0), Color(0xFFA33F14)),
    (Color(0xFF1F9A8A), Color(0xFFE2F3F0), Color(0xFF0F5F55)),
    (Color(0xFF5B6BE0), Color(0xFFE7E9FB), Color(0xFF3442A8)),
    (Color(0xFFC2457A), Color(0xFFF8E4EC), Color(0xFF8E2A55)),
  ];
}
