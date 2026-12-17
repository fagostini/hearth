import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../model.dart';
import '../src/rust/api.dart' as rust;
import 'widgets.dart';

// ---------- Week ----------

/// One child's week, from the PC or the demo.
class WeekData {
  WeekData(this.user, this.days, this.apps);
  final String user;
  final List<Day> days;
  final List<AppUse> apps;

  static WeekData fromPc(rust.ChildHistory h) {
    const letters = ['M', 'T', 'W', 'T', 'F', 'S', 'S'];
    final days = [
      for (final (i, d) in h.days.indexed)
        Day(
          letters[(DateTime.tryParse(d.date)?.weekday ?? 1) - 1],
          d.usedS.toInt() ~/ 60,
          d.extraS.toInt() ~/ 60,
          d.limitS.toInt() ~/ 60,
          today: i == h.days.length - 1,
        ),
    ];
    return WeekData(h.user, days, [for (final a in h.apps) AppUse(appName(a.app), a.seconds.toInt() ~/ 60)]);
  }
}

class WeekScreen extends StatefulWidget {
  const WeekScreen({super.key});
  @override
  State<WeekScreen> createState() => _WeekScreenState();
}

class _WeekScreenState extends State<WeekScreen> {
  int who = 0;

  @override
  void initState() {
    super.initState();
    hub?.refreshHistory().catchError((Object _) {});
  }

  @override
  Widget build(BuildContext context) {
    final h = hub;
    if (h == null) return _build(null);
    return ListenableBuilder(listenable: h, builder: (_, _) => _build(h));
  }

  Widget _build(Hub? h) {
    final live = h != null && h.history.isNotEmpty;
    if (!live && h != null && h.paired) return const Waiting(title: 'Week');
    final weeks = live
        ? [for (final x in h.history.values) WeekData.fromPc(x)]
        : [for (final c in Demo.children) WeekData(c.name, Demo.week, Demo.apps)];
    final colours = [
      for (final (i, w) in weeks.indexed)
        live ? h.paletteFor(w.user) : (Demo.children[i].color, Demo.children[i].tint, Demo.children[i].ink),
    ];
    final i = who.clamp(0, weeks.length - 1);
    final week = weeks[i];
    final (color, tint, ink) = colours[i];
    final total = week.days.fold(0, (s, d) => s + d.used);
    final maxApp = week.apps.fold(1, (m, a) => math.max(m, a.minutes));
    final barTint = Color.lerp(color, Colors.white, 0.55)!;
    return ListView(
      physics: const AlwaysScrollableScrollPhysics(), // pull-to-refresh even when short
      padding: const EdgeInsets.fromLTRB(20, 24, 20, 24),
      children: [
        Header(
          over: live ? 'Last 7 days' : 'Demo · 16–22 November',
          title: 'Week',
          trailing: weeks.length < 2
              ? null
              : ChildSwitch(
                  names: [for (final w in weeks) live ? Hub.display(w.user) : w.user],
                  inks: [for (final c in colours) c.$3],
                  selected: i,
                  onChanged: (n) => setState(() => who = n),
                ),
        ),
        const SizedBox(height: 18),
        Panel(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (weeks.length < 2)
                Text(live ? Hub.display(week.user) : week.user, style: display(18, weight: 700, color: ink)),
              Wrap(
                crossAxisAlignment: WrapCrossAlignment.end,
                spacing: 10,
                children: [
                  Text(hm(total), style: display(34)),
                  Padding(
                    padding: const EdgeInsets.only(bottom: 4),
                    child: Text('this week · ${hm((total / 7).round())} a day', style: body(13, color: C.muted)),
                  ),
                ],
              ),
              const SizedBox(height: 14),
              WeekChart(days: week.days, color: color, tint: barTint),
              const SizedBox(height: 12),
              Wrap(
                spacing: 16,
                runSpacing: 6,
                children: [
                  _legend(barTint, 'Used'),
                  _legend(color, 'Extra time used'),
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Container(width: 14, height: 2, color: C.ink),
                      const SizedBox(width: 6),
                      Text('Limit', style: body(12, color: C.muted)),
                    ],
                  ),
                ],
              ),
            ],
          ),
        ),
        const SizedBox(height: 14),
        Panel(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('Apps', style: display(18, weight: 700)),
              if (week.apps.isEmpty) ...[
                const SizedBox(height: 8),
                Text('Only apps with a limit are counted. Add one under Rules.', style: body(14, color: C.muted)),
              ],
              for (final a in week.apps) ...[
                const SizedBox(height: 12),
                Row(
                  children: [
                    Expanded(child: Text(a.name, style: body(14, weight: 600))),
                    Text(hm(a.minutes), style: body(14, color: C.soft)),
                  ],
                ),
                const SizedBox(height: 6),
                ClipRRect(
                  borderRadius: BorderRadius.circular(4),
                  child: LinearProgressIndicator(
                    value: a.minutes / maxApp,
                    minHeight: 8,
                    color: color,
                    backgroundColor: tint,
                  ),
                ),
              ],
            ],
          ),
        ),
        if (!live) ...[
          const SizedBox(height: 14),
          Panel(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('Blocked sites', style: display(18, weight: 700)),
                const SizedBox(height: 8),
                Text('23 attempts this week: tiktok.com 19, roblox.com 4', style: body(14, color: C.soft, height: 1.5)),
              ],
            ),
          ),
        ],
      ],
    );
  }

  Widget _legend(Color color, String label) => Row(
    mainAxisSize: MainAxisSize.min,
    children: [
      Container(
        width: 12,
        height: 12,
        decoration: BoxDecoration(color: color, borderRadius: BorderRadius.circular(3)),
      ),
      const SizedBox(width: 6),
      Text(label, style: body(12, color: C.muted)),
    ],
  );
}

class WeekChart extends StatelessWidget {
  const WeekChart({super.key, required this.days, required this.color, required this.tint});
  final List<Day> days;
  final Color color, tint;
  static const h = 160.0;

  @override
  Widget build(BuildContext context) {
    // Scale to the week's biggest bar or limit, at least 3 h; grid every 1, 2 or 4 h.
    final peak = days.fold(180, (m, d) => math.max(m, math.max(d.used, d.limit + d.extra)));
    final hours = (peak / 60).ceil();
    final step = hours <= 4 ? 1 : (hours <= 8 ? 2 : 4);
    final ticks = [for (var t = step; t <= hours; t += step) t];
    final maxMin = hours * 60.0;
    double y(int m) => m / maxMin * h;
    return Semantics(
      label:
          'Screen time per day: ${days.map((d) => '${d.label} ${hm(d.used)} of ${hm(d.limit)}${d.extra > 0 ? ' plus ${hm(d.extra)} extra' : ''}').join(', ')}',
      excludeSemantics: true,
      child: SizedBox(
        height: h + 22,
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            SizedBox(
              width: 28,
              height: h,
              child: Stack(
                clipBehavior: Clip.none,
                children: [
                  for (final hr in ticks)
                    Positioned(
                      right: 4,
                      bottom: y(hr * 60) - 6,
                      child: Text('$hr h', style: body(11, color: C.muted, height: 1)),
                    ),
                ],
              ),
            ),
            Expanded(
              child: Stack(
                clipBehavior: Clip.none,
                children: [
                  for (final hr in ticks)
                    Positioned(
                      left: 0,
                      right: 0,
                      top: h - y(hr * 60),
                      child: Container(height: 1, color: C.line),
                    ),
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      for (final d in days)
                        Expanded(
                          child: Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 4),
                            child: SizedBox(
                              height: h + 22,
                              child: Stack(
                                clipBehavior: Clip.none,
                                alignment: Alignment.bottomCenter,
                                children: [
                                  Positioned(
                                    bottom: 22,
                                    left: 0,
                                    right: 0,
                                    child: Column(
                                      mainAxisSize: MainAxisSize.min,
                                      children: [
                                        if (d.over > 0)
                                          Container(
                                            height: y(d.over),
                                            decoration: BoxDecoration(
                                              color: color,
                                              borderRadius: const BorderRadius.vertical(top: Radius.circular(8)),
                                            ),
                                          ),
                                        Container(
                                          height: y(d.used - d.over),
                                          decoration: BoxDecoration(
                                            color: d.today ? null : tint,
                                            gradient: d.today
                                                ? LinearGradient(
                                                    begin: Alignment.topLeft,
                                                    end: const Alignment(-0.6, -0.8),
                                                    colors: [color, tint],
                                                    stops: const [0.5, 0.5],
                                                    tileMode: TileMode.repeated,
                                                  )
                                                : null,
                                            borderRadius: BorderRadius.vertical(
                                              top: Radius.circular(d.over > 0 ? 0 : 8),
                                              bottom: const Radius.circular(4),
                                            ),
                                          ),
                                        ),
                                      ],
                                    ),
                                  ),
                                  Positioned(
                                    bottom: 22 + y(d.limit) - 1,
                                    left: -3,
                                    right: -3,
                                    child: Container(height: 2, color: C.ink),
                                  ),
                                  Positioned(
                                    bottom: 0,
                                    child: Text(
                                      d.label,
                                      style: body(
                                        11,
                                        weight: d.today ? 700 : 500,
                                        color: d.today ? C.ink : C.muted,
                                        height: 1.4,
                                      ),
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
