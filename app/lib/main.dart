import 'package:material_ui/material_ui.dart';

import 'hub.dart';
import 'push.dart';
import 'screens.dart';
import 'src/rust/frb_generated.dart';

/// Live connection to the PC on screen. Null in tests and previews: screens show demo data.
Hub? hub;

/// Every paired PC (several homes, or a PC per child); [hub] is the one on screen.
List<Hub> hubs = [];

/// Bumped when another PC is put on screen: the screens start over for it.
final pcChanged = ValueNotifier(0);

void selectHub(Hub h) {
  hub = h;
  pcChanged.value++;
  h.remember(); // the app opens on it next time
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  try {
    hubs = await Hub.openAll();
    hub = Hub.remembered(hubs);
  } catch (e) {
    // Secure storage unreadable (e.g. a keystore glitch): say so instead of a blank screen.
    runApp(
      MaterialApp(
        home: Scaffold(
          body: SafeArea(
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Text("Hearth couldn't open its secure storage. Close the app and open it again.\n\n($e)"),
            ),
          ),
        ),
      ),
    );
    return;
  }
  runApp(const HearthApp());
  await Push.start(hubs);
}

/// Hourly background check, run by Android's WorkManager in a separate isolate (see
/// Push.schedule). Must be a top-level entry point.
@pragma('vm:entry-point')
void backgroundCheck() => Push.runChecks(() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
});

/// Palette and type from the design canvas ("Hearth Parent App").
class C {
  static const ground = Color(0xFFF1F2F8);
  static const surface = Color(0xFFFFFFFF);
  static const ink = Color(0xFF171A2C);
  static const muted = Color(0xFF5D6178);
  static const soft = Color(0xFF3C4058);
  static const line = Color(0xFFE1E3EE);
  static const chip = Color(0xFFE3E5EF);
  static const action = Color(0xFFC4501F); // primary button, white text 4.6:1
  static const night = Color(0xFF171A2C);
  static const nightCard = Color(0xFF232742);
  static const mint = Color(0xFF9BE3D8);
}

FontWeight _w(double weight) => FontWeight.values[((weight ~/ 100).clamp(1, 9)) - 1];

TextStyle display(double size, {double weight = 800, Color color = C.ink, double height = 1.05}) => TextStyle(
  fontFamily: 'Bricolage',
  fontSize: size,
  fontWeight: _w(weight),
  fontVariations: [FontVariation.weight(weight)],
  letterSpacing: size >= 28 ? -0.02 * size : 0,
  height: height,
  color: color,
);

TextStyle body(double size, {double weight = 400, Color color = C.ink, double height = 1.4}) => TextStyle(
  fontFamily: 'Inter',
  fontSize: size,
  fontWeight: _w(weight),
  fontVariations: [FontVariation.weight(weight)],
  height: height,
  color: color,
  fontFeatures: const [FontFeature.tabularFigures()],
);

class HearthApp extends StatelessWidget {
  const HearthApp({super.key, this.home});
  final Widget? home;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Hearth',
      debugShowCheckedModeBanner: false,
      navigatorKey: navigator,
      theme: ThemeData(
        useMaterial3: true,
        scaffoldBackgroundColor: C.ground,
        colorScheme: ColorScheme.fromSeed(seedColor: C.action, surface: C.surface),
        fontFamily: 'Inter',
        navigationBarTheme: NavigationBarThemeData(
          backgroundColor: C.surface,
          indicatorColor: C.chip,
          labelTextStyle: WidgetStateProperty.resolveWith(
            (s) => body(12, weight: 500, color: s.contains(WidgetState.selected) ? C.ink : C.muted),
          ),
        ),
      ),
      home:
          home ??
          ValueListenableBuilder(
            valueListenable: pcChanged,
            builder: (_, _, _) => KeyedSubtree(key: ValueKey(hub), child: const Shell()),
          ),
    );
  }
}

class Shell extends StatefulWidget {
  const Shell({super.key, this.initialTab = 0});
  final int initialTab;

  @override
  State<Shell> createState() => _ShellState();
}

class _ShellState extends State<Shell> {
  late int tab = widget.initialTab;
  @override
  Widget build(BuildContext context) {
    final h = hub;
    if (h != null && !h.paired) {
      return ListenableBuilder(listenable: h, builder: (_, _) => h.paired ? _tabs() : const PairScreen(first: true));
    }
    return _tabs();
  }

  /// Pull down to ask the PC for everything again (Today has its own, with a result message).
  Widget _pull(Widget screen) {
    final h = hub;
    return h == null ? screen : RefreshIndicator(onRefresh: () => h.refresh(), child: screen);
  }

  Widget _tabs() {
    return Scaffold(
      body: SafeArea(
        bottom: false,
        child: IndexedStack(
          index: tab,
          children: [const TodayScreen(), _pull(const WeekScreen()), _pull(const RulesScreen())],
        ),
      ),
      bottomNavigationBar: NavigationBar(
        selectedIndex: tab,
        onDestinationSelected: (i) => setState(() => tab = i),
        destinations: const [
          NavigationDestination(
            icon: Icon(Icons.schedule_outlined),
            selectedIcon: Icon(Icons.schedule),
            label: 'Today',
          ),
          NavigationDestination(
            icon: Icon(Icons.bar_chart_outlined),
            selectedIcon: Icon(Icons.bar_chart),
            label: 'Week',
          ),
          NavigationDestination(icon: Icon(Icons.tune_outlined), selectedIcon: Icon(Icons.tune), label: 'Rules'),
        ],
      ),
    );
  }
}
