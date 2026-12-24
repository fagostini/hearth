import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../main.dart';
import '../model.dart';
import '../hub.dart';
import '../src/rust/api.dart' as rust;

// ---------- shared pieces ----------

class Header extends StatelessWidget {
  const Header({super.key, required this.over, required this.title, this.trailing});
  final String over;
  final String title;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.end,
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(over, style: body(13, weight: 500, color: C.muted)),
              const SizedBox(height: 2),
              Semantics(header: true, child: Text(title, style: display(40))),
            ],
          ),
        ),
        ?trailing,
      ],
    );
  }
}

class Panel extends StatelessWidget {
  const Panel({super.key, required this.child, this.color = C.surface, this.padding = 18});
  final Widget child;
  final Color color;
  final double padding;

  @override
  Widget build(BuildContext context) => Material(
    color: color,
    borderRadius: BorderRadius.circular(22),
    child: Padding(padding: EdgeInsets.all(padding), child: child),
  );
}

class Pill extends StatelessWidget {
  const Pill(this.text, {super.key, required this.bg, required this.fg});
  final String text;
  final Color bg, fg;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
    decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(999)),
    child: Text(text, style: body(12, weight: 600, color: fg, height: 1.2)),
  );
}

class Avatar extends StatelessWidget {
  const Avatar(this.child, {super.key, this.size = 44});
  final Child child;
  final double size;

  @override
  Widget build(BuildContext context) => Container(
    width: size,
    height: size,
    alignment: Alignment.center,
    decoration: BoxDecoration(color: child.color, shape: BoxShape.circle),
    child: Text(child.name[0], style: display(size * 0.42, color: Colors.white, height: 1)),
  );
}

/// Pulsing dot: the PC is online. Still when the system asks for reduced motion.
class LiveDot extends StatefulWidget {
  const LiveDot({super.key, required this.color});
  final Color color;
  @override
  State<LiveDot> createState() => _LiveDotState();
}

class _LiveDotState extends State<LiveDot> with SingleTickerProviderStateMixin {
  late final AnimationController c = AnimationController(vsync: this, duration: const Duration(milliseconds: 2400));

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    MediaQuery.of(context).disableAnimations ? c.stop() : c.repeat();
  }

  @override
  void dispose() {
    c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => AnimatedBuilder(
    animation: c,
    builder: (_, _) {
      final t = math.sin(c.value * math.pi);
      return Container(
        width: 8,
        height: 8,
        decoration: BoxDecoration(
          color: widget.color,
          shape: BoxShape.circle,
          boxShadow: [
            BoxShadow(
              color: widget.color.withValues(alpha: 0.45 * (1 - t)),
              spreadRadius: 6 * t,
            ),
          ],
        ),
      );
    },
  );
}

// ---------- the time ring ----------

class Ring extends StatelessWidget {
  const Ring({super.key, required this.child, this.size = 112});
  final Child child;
  final double size;

  @override
  Widget build(BuildContext context) {
    final fraction = child.limitMin == 0 ? 0.0 : child.leftMin / child.limitMin;
    final reduce = MediaQuery.of(context).disableAnimations;
    return Semantics(
      label: child.locked
          ? '${child.name}: no time left, screen locked'
          : '${child.name}: ${child.leftMin} of ${child.limitMin} minutes left',
      excludeSemantics: true,
      child: TweenAnimationBuilder<double>(
        tween: Tween(begin: reduce ? fraction : 0, end: fraction),
        duration: const Duration(milliseconds: 1100),
        curve: Curves.easeOutCubic,
        builder: (_, v, _) => CustomPaint(
          size: Size.square(size),
          painter: _RingPainter(v, child.color, child.tint),
          child: SizedBox.square(
            dimension: size,
            child: Column(
              mainAxisAlignment: MainAxisAlignment.center,
              children: [
                if (child.locked)
                  Icon(Icons.lock_outline, color: child.ink, size: 30)
                else
                  Text('${child.leftMin}', style: display(size * 0.3, height: 1)),
                const SizedBox(height: 2),
                Text(child.locked ? 'locked' : 'min left', style: body(11, weight: 500, color: C.muted, height: 1.1)),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _RingPainter extends CustomPainter {
  _RingPainter(this.fraction, this.color, this.track);
  final double fraction;
  final Color color, track;

  @override
  void paint(Canvas canvas, Size size) {
    const stroke = 11.0;
    final rect = (Offset.zero & size).deflate(stroke / 2 + 2);
    final p = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = stroke
      ..strokeCap = StrokeCap.round;
    canvas.drawArc(rect, 0, math.pi * 2, false, p..color = track);
    if (fraction > 0) canvas.drawArc(rect, -math.pi / 2, math.pi * 2 * fraction, false, p..color = color);
  }

  @override
  bool shouldRepaint(_RingPainter o) => o.fraction != fraction || o.color != color;
}

// ---------- shared by several screens ----------

/// Pick one child. `names` are display names, `inks` their text colours.
class ChildSwitch extends StatelessWidget {
  const ChildSwitch({
    super.key,
    required this.names,
    required this.inks,
    required this.selected,
    required this.onChanged,
  });
  final List<String> names;
  final List<Color> inks;
  final int selected;
  final ValueChanged<int> onChanged;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.all(4),
    decoration: BoxDecoration(color: C.chip, borderRadius: BorderRadius.circular(999)),
    child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (final (i, n) in names.indexed)
          Semantics(
            selected: i == selected,
            button: true,
            child: TextButton(
              onPressed: () => onChanged(i),
              style: TextButton.styleFrom(
                minimumSize: const Size(56, 36),
                backgroundColor: i == selected ? C.surface : Colors.transparent,
                foregroundColor: i == selected ? inks[i] : C.soft,
                shape: const StadiumBorder(),
                textStyle: body(13, weight: 600),
              ),
              child: Text(n),
            ),
          ),
      ],
    ),
  );
}

/// "org.kde.konsole" -> "Konsole", "firefox_firefox" -> "Firefox".
String appName(String id) {
  if (id == 'games') return 'All games';
  // Time on the child's own phone (Hearth Kid), reported by app name.
  if (id.startsWith('phone:')) return '${id.substring(6)} (phone)';
  if (id.startsWith('steam:')) {
    final g = hub?.rules.values.expand((r) => r.games).where((g) => g.id == id).firstOrNull;
    return g?.name ?? 'Steam game ${id.substring(6)}';
  }
  // The name its menu entry has, once the PC's app list was asked for (adding an app).
  final known = hub?.installed.values.expand((a) => a).where((g) => g.id == id).firstOrNull;
  if (known != null) return known.name;
  final last = id.split('.').last.split('_').first;
  return last.isEmpty ? id : last[0].toUpperCase() + last.substring(1);
}

/// What a tamper alert means, in words.
/// One parent action, in words: "Anna's phone gave Mia 15 more minutes".
String auditText(rust.AuditItem e) {
  final name = Hub.display(e.user);
  return switch (e.kind) {
    'approved' => '${e.who} said yes to $name: ${e.n} more minutes',
    'declined' => '${e.who} said no to $name\'s request',
    'grant' => '${e.who} gave $name ${e.n} more minutes',
    'pin' => 'Parent PIN gave $name ${e.n} more minutes',
    'pinfail' => 'Wrong parent PIN 5 times on $name\'s account',
    'lock' => '${e.who} locked $name for today',
    'unlock' => '${e.who} unlocked $name',
    'rules' => '${e.who} changed $name\'s rules',
    'teen' => 'Teen mode switched on for $name (the date you set)',
    _ => '${e.who}: ${e.kind} for $name',
  };
}

String alertText(Alert a) {
  final name = Hub.display(a.user), app = appName(a.app);
  return switch (a.kind) {
    'reopen' => '$name keeps reopening $app after Hearth closed it.',
    'elsewhere' => '$name started $app another way (from a terminal or a renamed copy) after its limit.',
    'linger' => '$name set apps to keep running after logging out. Hearth turned that off.',
    'clock' => 'The PC\'s clock was changed while $name was using it.',
    'unlocks' => '$name keeps unlocking the PC after time ran out (the apps stay paused).',
    'pin' => 'The parent PIN was used on the PC to give $name ${a.app} more minutes.',
    'pinfail' => 'Someone typed a wrong parent PIN 5 times on $name\'s account. It\'s blocked for 15 minutes.',
    'phone_quiet' => '$name\'s phone hasn\'t reported for 6 hours. It may be off or offline, or Hearth Kid was removed.',
    'phone_limits' => 'App limits were switched off on $name\'s phone (Hearth Kid in Accessibility settings).',
    _ => 'Something unusual happened on $name\'s account.',
  };
}

/// A paired phone still waiting for the PC's first answer (never demo data: it would look real).
class Waiting extends StatelessWidget {
  const Waiting({super.key, required this.title});
  final String title;

  @override
  Widget build(BuildContext context) => ListView(
    padding: const EdgeInsets.fromLTRB(20, 24, 20, 24),
    children: [
      Header(over: 'Family PC', title: title),
      const SizedBox(height: 18),
      Panel(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('Waiting for the PC… Make sure it is on and connected.', style: body(14, color: C.muted)),
            const SizedBox(height: 8),
            TextButton(onPressed: () => hub?.refresh(), child: const Text('Try again')),
          ],
        ),
      ),
    ],
  );
}
