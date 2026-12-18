import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:material_ui/material_ui.dart' show MaterialPageRoute;
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:unifiedpush/unifiedpush.dart';
import 'package:workmanager/workmanager.dart';

import 'hub.dart';
import 'main.dart' show backgroundCheck, hubs, selectHub;
import 'screens.dart' show RequestScreen, alertText, auditText;

/// Lets a notification tap open a screen from outside the widget tree.
final navigator = GlobalKey<NavigatorState>();

/// Wake-ups while the app is closed, through UnifiedPush (the ntfy app, or any other
/// distributor). The PC posts the same sealed envelope it puts on the relay; we decrypt
/// it here and show an ordinary notification. Android only for now.
/// ponytail: Firebase (embedded FCM distributor) for phones without a distributor app.
class Push {
  static final _notes = FlutterLocalNotificationsPlugin();
  static bool _ready = false;

  /// Whether a distributor app is installed. False -> the app shows how to get one.
  static bool available = false;

  /// The push endpoint every paired PC posts to (one per phone, shared by all PCs).
  static String? _endpoint;

  static Future<void> start(List<Hub> all) async {
    if (_ready) return;
    if (Platform.isLinux) {
      // Desktop: no wake-ups while closed, but desktop notifications while Hearth runs in
      // the background (window unfocused or minimised).
      _ready = true;
      await _notes.initialize(
        settings: const InitializationSettings(linux: LinuxInitializationSettings(defaultActionName: 'Open')),
        onDidReceiveNotificationResponse: (r) => _open(r.payload),
      );
      for (final h in all) {
        adopt(h);
      }
      return;
    }
    if (!Platform.isAndroid) return;
    _ready = true;
    await schedule();
    await _notes.initialize(
      settings: const InitializationSettings(android: AndroidInitializationSettings('@drawable/ic_stat_hearth')),
      onDidReceiveNotificationResponse: (r) => _open(r.payload),
    );
    // Tapped while Hearth wasn't running: the tap started the app.
    final launch = await _notes.getNotificationAppLaunchDetails();
    if (launch?.didNotificationLaunchApp ?? false) _open(launch!.notificationResponse?.payload);
    // Listen before UnifiedPush starts: a wake-up can deliver its message during startup.
    for (final h in all) {
      adopt(h);
    }
    await UnifiedPush.initialize(
      onNewEndpoint: (e, _) {
        _endpoint = e.url;
        for (final h in hubs.where((h) => h.paired)) {
          h.setPush(e.url);
        }
      },
      onUnregistered: (_) {
        _endpoint = null;
        for (final h in hubs.where((h) => h.paired)) {
          h.setPush(null);
        }
      },
      onMessage: (m, _) => _onMessage(m.content),
    );
    available = await UnifiedPush.tryUseCurrentOrDefaultDistributor();
    for (final h in all) {
      h.touch(); // the Today hint depends on this
      await _announce(h); // anything that arrived before we were listening
      await _register(h);
    }
  }

  /// Notifications (and, on Android, wake-ups) for one more PC.
  static void adopt(Hub h) {
    if (Platform.isAndroid) {
      h.addListener(() {
        _register(h); // pairing done later -> register then
        _announce(h);
      });
      // A PC paired after registration: give it the endpoint the others have.
      if (_endpoint != null && h.paired) h.setPush(_endpoint);
    } else if (Platform.isLinux) {
      h.addListener(() => _announce(h));
    }
  }

  /// Hourly check, in case a wake-up never came (ntfy not running, phone offline).
  /// Android may run it later to save battery; Today also has pull-to-refresh.
  static Future<void> schedule() async {
    await Workmanager().initialize(backgroundCheck);
    await Workmanager().registerPeriodicTask(
      'hearth-check',
      'check',
      frequency: const Duration(hours: 1),
      existingWorkPolicy: ExistingPeriodicWorkPolicy.keep,
      constraints: Constraints(networkType: NetworkType.connected),
    );
  }

  /// WorkManager's side: fetch what the PC sent since the app last looked and
  /// announce new requests. Needs no answer from the PC, so it works while it's off.
  static void runChecks(Future<void> Function() init) => Workmanager().executeTask((_, _) async {
    try {
      await init();
      final all = (await Hub.openAll()).where((h) => h.paired).toList();
      if (all.isEmpty) return true;
      await _notes.initialize(
        settings: const InitializationSettings(android: AndroidInitializationSettings('@drawable/ic_stat_hearth')),
      );
      _ready = true;
      for (final hub in all) {
        final news = await hub.poll();
        for (final m in news) {
          hub.deliver(m);
        }
        await _announce(hub);
        debugPrint('hearth: background check (${hub.name}): ${news.length} new');
      }
    } catch (e) {
      debugPrint('hearth: background check failed: $e');
    }
    return true; // a failed check just waits for the next hour
  });

  /// Installed distributors (Android package names) and the one in use.
  static Future<List<String>> distributors() async => Platform.isAndroid ? await UnifiedPush.getDistributors() : [];
  static Future<String?> current() async => Platform.isAndroid ? await UnifiedPush.getDistributor() : null;

  /// Switch distributor: unregister from the old one, register with the new; the
  /// new endpoint reaches the PC through onNewEndpoint.
  static Future<void> use(Hub hub, String distributor) async {
    await UnifiedPush.unregister();
    await UnifiedPush.saveDistributor(distributor);
    available = true;
    _registered = false;
    await _register(hub);
  }

  /// Friendly name for a distributor package.
  static String label(String pkg) => switch (pkg) {
    'io.heckel.ntfy' => 'ntfy',
    _ when pkg.contains('murena') || pkg.startsWith('foundation.e') => 'Murena (/e/OS)',
    _ when pkg.contains('microg') || pkg == 'com.google.android.gms' => 'microG',
    _ => pkg,
  };

  static bool _registered = false;

  static Future<void> _register(Hub hub) async {
    if (!available || !hub.paired || _registered) return;
    _registered = true; // set first: hub changes call this again while it's still running
    try {
      await UnifiedPush.register();
    } catch (e) {
      _registered = false; // retried on the next hub change
      debugPrint('hearth: push registration failed: $e');
      return;
    }
    await _notes
        .resolvePlatformSpecificImplementation<AndroidFlutterLocalNotificationsPlugin>()
        ?.requestNotificationsPermission();
  }

  /// A wake-up is sealed for one PC's pairing: try each.
  static Future<void> _onMessage(List<int> content) async {
    for (final hub in hubs.where((h) => h.paired)) {
      try {
        final msg = await hub.openPush(content);
        if (msg != null) return hub.deliver(msg);
      } catch (e) {
        // Normal for another PC's message, or when the relay listener got it first.
        debugPrint('push message not for ${hub.name}: $e');
      }
    }
  }

  /// Open the answer screen for request `id`. After a cold start the request may not
  /// be here yet (the PC resends unanswered ones when asked for a status), so wait for
  /// it a little.
  static Future<void> _open(String? id) async {
    debugPrint('hearth: notification tapped ($id)');
    if (id == null) return;
    for (var i = 0; i < 40; i++) {
      final hub = hubs.where((h) => h.requests.any((r) => r.id == id)).firstOrNull;
      final req = hub?.requests.firstWhere((r) => r.id == id);
      final nav = navigator.currentState;
      if (hub != null && req != null && nav != null) {
        selectHub(hub); // the answer goes to the PC that asked
        await Future<void>.delayed(Duration.zero); // let the screens start over for it
        navigator.currentState?.push(MaterialPageRoute(builder: (_) => RequestScreen(req: req)));
        return;
      }
      await Future<void>.delayed(const Duration(milliseconds: 250));
    }
    debugPrint('hearth: request $id not found after 10 s');
    // Answered elsewhere or gone: Today shows what's left.
  }

  /// A plain notification on the 'learning' channel (the weekly digest).
  static Future<void> learning(String title, String text) async {
    if (!_ready) return;
    await _notes.show(
      id: Object.hash(title, text), // a later one doesn't replace a different one (a worry flag)
      title: title,
      body: text,
      notificationDetails: NotificationDetails(
        android: AndroidNotificationDetails(
          'learning',
          'Learning',
          channelDescription: 'The weekly learning summary',
          styleInformation: BigTextStyleInformation(text),
          icon: 'ic_stat_hearth',
          color: const Color(0xFFE8622C),
        ),
      ),
    );
  }

  /// Take an answered request's notification away.
  static Future<void> dismiss(String id) async {
    if (_ready) await _notes.cancel(id: id.hashCode);
  }

  /// Requests already announced, so each shows once whichever path brought it.
  static final Set<String> _shown = {};

  /// A new request while Hearth isn't on screen -> notification. Runs on every hub
  /// change, so it doesn't matter whether the push or the live relay delivered it.
  static Future<void> _announce(Hub hub) async {
    final inFront = WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed;
    for (final a in hub.alerts) {
      if (!_shown.add('alert:${a.id}') || inFront) continue;
      await _notes.show(
        id: a.id.hashCode,
        title: 'Hearth: check on ${Hub.display(a.user)}',
        body: alertText(a),
        notificationDetails: const NotificationDetails(
          android: AndroidNotificationDetails(
            'alerts',
            'Rule alerts',
            channelDescription: 'A child seems to be getting around the rules',
            importance: Importance.high,
            priority: Priority.high,
            icon: 'ic_stat_hearth',
            color: Color(0xFFE8622C),
          ),
        ),
      );
    }
    for (final e in hub.news) {
      if (!_shown.add('audit:${e.at}:${e.kind}:${e.user}') || inFront) continue;
      await _notes.show(
        id: '${e.at}${e.kind}${e.user}'.hashCode,
        title: 'Hearth',
        body: auditText(e),
        notificationDetails: const NotificationDetails(
          android: AndroidNotificationDetails(
            'activity',
            'Other parent',
            channelDescription: 'What another parent did on the family PC',
            icon: 'ic_stat_hearth',
            color: Color(0xFFE8622C),
          ),
        ),
      );
    }
    for (final r in hub.requests) {
      if (!_shown.add(r.id) || inFront) continue;
      await _notes.show(
        id: r.id.hashCode,
        payload: r.id,
        title: '${r.child.name} wants ${r.minutes} more minutes',
        body: r.reason.isEmpty ? 'Tap to answer.' : '“${r.reason}”',
        notificationDetails: const NotificationDetails(
          android: AndroidNotificationDetails(
            'requests',
            'Time requests',
            channelDescription: 'A child asks for more screen time',
            importance: Importance.high,
            priority: Priority.high,
            icon: 'ic_stat_hearth',
            color: Color(0xFFE8622C),
          ),
        ),
      );
    }
  }
}
