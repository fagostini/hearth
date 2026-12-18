import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../main.dart';
import '../push.dart';
import '../model.dart';
import 'widgets.dart';

// ---------- More time request ----------

class RequestScreen extends StatefulWidget {
  const RequestScreen({super.key, required this.req});
  final TimeRequest req;
  @override
  State<RequestScreen> createState() => _RequestScreenState();
}

class _RequestScreenState extends State<RequestScreen> {
  late int minutes = widget.req.minutes;
  bool? approved;
  bool sending = false;

  Future<void> _send(bool approve) async {
    final h = hub;
    if (h == null || widget.req.id == 'demo') return setState(() => approved = approve);
    setState(() => sending = true);
    try {
      await h.answer(widget.req, approve: approve, minutes: minutes);
      await Push.dismiss(widget.req.id);
      if (mounted) setState(() => approved = approve);
    } catch (e) {
      if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('Not sent: $e. Try again.')));
    } finally {
      if (mounted) setState(() => sending = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final r = widget.req, c = r.child;
    return Scaffold(
      appBar: AppBar(
        backgroundColor: C.ground,
        surfaceTintColor: Colors.transparent,
        title: Text('Request', style: body(16, weight: 600)),
      ),
      body: SafeArea(
        // Scrolls so the answer buttons stay reachable with large text or a small screen.
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(20, 8, 20, 20),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Center(
                child: Container(
                  decoration: BoxDecoration(
                    shape: BoxShape.circle,
                    border: Border.all(color: c.tint, width: 8),
                  ),
                  child: Avatar(c, size: 84),
                ),
              ),
              const SizedBox(height: 14),
              Text(
                '${c.name} wants ${r.minutes} more minutes',
                textAlign: TextAlign.center,
                style: display(30, height: 1.1),
              ),
              const SizedBox(height: 14),
              Center(
                child: Container(
                  constraints: const BoxConstraints(maxWidth: 300),
                  padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 14),
                  decoration: const BoxDecoration(
                    color: C.surface,
                    borderRadius: BorderRadius.only(
                      topLeft: Radius.circular(20),
                      topRight: Radius.circular(20),
                      bottomRight: Radius.circular(20),
                      bottomLeft: Radius.circular(6),
                    ),
                  ),
                  child: Text('“${r.reason}”', style: body(16, height: 1.45)),
                ),
              ),
              const SizedBox(height: 22),
              Row(
                children: [
                  for (final (k, v) in [
                    ('USED', hm(c.usedMin)),
                    ('LOCKED', r.lockedAt),
                    ('BEDTIME', r.bedtime),
                  ].where((e) => e.$2.isNotEmpty)) ...[
                    Expanded(
                      child: Panel(
                        padding: 12,
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(k, style: body(11, weight: 600, color: C.muted).copyWith(letterSpacing: 0.66)),
                            const SizedBox(height: 4),
                            Text(v, style: body(15, weight: 600)),
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                  ],
                ],
              ),
              const SizedBox(height: 22),
              AnimatedSwitcher(
                duration: const Duration(milliseconds: 250),
                child: approved == null ? _choose(c) : _done(c),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _choose(Child c) => Column(
    key: const ValueKey('choose'),
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Text('How much?', style: body(13, weight: 600, color: C.muted)),
      const SizedBox(height: 12),
      Row(
        children: [
          // What the child asked for first, so it's always one tap away.
          for (final (i, n) in {widget.req.minutes, 10, 15, 30}.indexed) ...[
            Expanded(
              child: Semantics(
                selected: n == minutes,
                button: true,
                child: OutlinedButton(
                  onPressed: () => setState(() => minutes = n),
                  style: OutlinedButton.styleFrom(
                    minimumSize: const Size.fromHeight(52),
                    backgroundColor: n == minutes ? C.ink : C.surface,
                    foregroundColor: n == minutes ? Colors.white : C.ink,
                    side: BorderSide(color: n == minutes ? C.ink : C.line, width: 2),
                    shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(16)),
                    padding: const EdgeInsets.symmetric(horizontal: 4),
                    textStyle: body(16, weight: 600),
                  ),
                  child: Text('+$n min'),
                ),
              ),
            ),
            if (i < {widget.req.minutes, 10, 15, 30}.length - 1) const SizedBox(width: 8),
          ],
        ],
      ),
      const SizedBox(height: 28),
      FilledButton(
        onPressed: sending ? null : () => _send(true),
        style: FilledButton.styleFrom(
          minimumSize: const Size.fromHeight(56),
          backgroundColor: C.action,
          shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(18)),
          textStyle: body(17, weight: 600),
        ),
        child: Text('Give $minutes minutes'),
      ),
      const SizedBox(height: 6),
      TextButton(
        onPressed: sending ? null : () => _send(false),
        style: TextButton.styleFrom(
          minimumSize: const Size.fromHeight(48),
          foregroundColor: C.ink,
          textStyle: body(15, weight: 600),
        ),
        child: const Text('Not today'),
      ),
    ],
  );

  Widget _done(Child c) => Column(
    key: const ValueKey('done'),
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Semantics(
        liveRegion: true,
        child: Panel(
          color: C.night,
          padding: 22,
          child: Column(
            children: [
              const Icon(Icons.check_circle_outline, color: C.mint, size: 36),
              const SizedBox(height: 10),
              Text(
                approved! ? 'Sent to the PC' : 'Told ${c.name} no',
                style: display(20, weight: 700, color: Colors.white),
              ),
              const SizedBox(height: 8),
              Text(
                approved!
                    ? c.locked
                          ? '${c.name} can unlock the screen now and has $minutes more minutes today.'
                          : '${c.name} now has $minutes more minutes today.'
                    : '${c.name} sees “Your parent said no this time.” The screen stays locked.',
                textAlign: TextAlign.center,
                style: body(14, color: const Color(0xFFD7DAE8), height: 1.45),
              ),
            ],
          ),
        ),
      ),
      const SizedBox(height: 16),
      TextButton(
        onPressed: () => Navigator.of(context).maybePop(),
        style: TextButton.styleFrom(
          minimumSize: const Size.fromHeight(48),
          backgroundColor: C.chip,
          foregroundColor: C.ink,
          textStyle: body(15, weight: 600),
        ),
        child: const Text('Done'),
      ),
    ],
  );
}
