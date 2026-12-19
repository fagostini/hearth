import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../push.dart';
import '../model.dart';
import 'widgets.dart';
import 'request.dart';
import 'pair.dart';
import 'activity.dart';
import 'modules.dart';
import '../modules.dart';
import '../src/rust/api.dart' as rust;

// ---------- Today ----------

String _hm(DateTime t) => '${t.hour.toString().padLeft(2, '0')}:${t.minute.toString().padLeft(2, '0')}';

/// "18:42", or "16/12 18:42" when not today (a cached status from an earlier day).
String _seen(DateTime t) {
  final n = DateTime.now();
  return t.year == n.year && t.month == n.month && t.day == n.day ? _hm(t) : '${t.day}/${t.month} ${_hm(t)}';
}

String _today() {
  const days = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
  const months = [
    'January',
    'February',
    'March',
    'April',
    'May',
    'June',
    'July',
    'August',
    'September',
    'October',
    'November',
    'December',
  ];
  final n = DateTime.now();
  return '${days[n.weekday - 1]} ${n.day} ${months[n.month - 1]} · ${n.hour.toString().padLeft(2, '0')}:${n.minute.toString().padLeft(2, '0')}';
}

class TodayScreen extends StatelessWidget {
  const TodayScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final h = hub;
    if (h == null) return _build(context, null);
    return ListenableBuilder(listenable: h, builder: (context, _) => _build(context, h));
  }

  Widget _build(BuildContext context, Hub? h) {
    final live = h?.live ?? false;
    // Demo data only when no PC is paired; a paired app waiting for its first update
    // shows nothing rather than sample children someone could mistake for real.
    final demo = h == null || !h.paired;
    final kids = live ? h!.children! : (demo ? Demo.children : <Child>[]);
    final reqs = h != null && h.paired ? h.requests : [Demo.request];
    final stale = h?.staleSince;
    final list = ListView(
      // Always scrollable, so pull-to-refresh works when the list is short.
      physics: const AlwaysScrollableScrollPhysics(),
      padding: const EdgeInsets.fromLTRB(20, 24, 20, 24),
      children: [
        Header(
          over: demo ? 'Sunday 22 November · 17:46' : (stale == null ? _today() : 'Last update ${_seen(stale)}'),
          title: 'Today',
          trailing: Material(
            color: C.surface,
            shape: const StadiumBorder(),
            child: InkWell(
              customBorder: const StadiumBorder(),
              onTap: () => _pcSheet(context),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 12),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    LiveDot(color: h?.problem == null && stale == null ? const Color(0xFF1F9A8A) : C.muted),
                    const SizedBox(width: 8),
                    Text(
                      '${h?.name ?? 'Family PC'}${h?.problem != null || stale != null ? ' · offline' : ''}',

                      style: body(12, weight: 600, color: const Color(0xFF13776A), height: 1.2),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
        if (h?.problem != null) ...[
          const SizedBox(height: 14),
          Container(
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(color: const Color(0xFFFBE9E0), borderRadius: BorderRadius.circular(16)),
            child: Text(
              // The raw error is in the Family PC sheet; here, plain words.
              h!.problem!.contains('daily message limit')
                  ? 'The relay\'s daily message limit is used up (ntfy.sh counts every device on your internet together). It resets within a day.'
                  : 'Can\'t reach Hearth\'s relay right now. Retrying…',
              style: body(13, color: const Color(0xFFA33F14)),
            ),
          ),
        ],
        for (final a in h?.alerts ?? const <Alert>[]) ...[
          const SizedBox(height: 14),
          Container(
            padding: const EdgeInsets.fromLTRB(14, 6, 4, 6),
            decoration: BoxDecoration(color: const Color(0xFFFBE9E0), borderRadius: BorderRadius.circular(16)),
            child: Row(
              children: [
                const Icon(Icons.warning_amber_rounded, color: Color(0xFFA33F14)),
                const SizedBox(width: 12),
                Expanded(
                  child: Text(alertText(a), style: body(13, color: const Color(0xFFA33F14))),
                ),
                IconButton(
                  icon: const Icon(Icons.close, size: 20),
                  tooltip: 'Dismiss',
                  onPressed: () => h!.dismissAlert(a),
                ),
              ],
            ),
          ),
        ],
        if (live && Platform.isAndroid && !Push.available) ...[
          const SizedBox(height: 14),
          Container(
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(
              border: Border.all(color: C.line),
              borderRadius: BorderRadius.circular(16),
            ),
            child: Text(
              'To hear about requests while Hearth is closed, install the free ntfy app (F-Droid or Play Store), '
              'then reopen Hearth.',
              style: body(13, color: C.muted),
            ),
          ),
        ],
        for (final req in reqs) ...[const SizedBox(height: 18), _RequestCard(req: req)],
        const SizedBox(height: 18),
        if (h != null && h.paired && !live) ...[
          Panel(
            child: Text('Waiting for the first update from the PC…', style: body(14, color: C.muted)),
          ),
          const SizedBox(height: 14),
        ],
        for (final c in kids) ...[
          GestureDetector(
            onTap: h != null && live && h.canAct && c.user.isNotEmpty ? () => _childSheet(context, h, c) : null,
            child: Panel(
              child: Row(
                children: [
                  Ring(child: c),
                  const SizedBox(width: 18),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(c.name, style: display(22, weight: 700)),
                        const SizedBox(height: 6),
                        Text(c.note, style: body(13, color: C.muted)),
                        const SizedBox(height: 8),
                        Pill(c.pill, bg: c.tint, fg: c.ink),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
          const SizedBox(height: 14),
        ],
        // What's in force, and what the filter stopped today.
        if (demo ? 'SafeSearch on · 4 sites blocked today' : (live ? webSummary(h.rules.values, kids) : null)
            case final web?)
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
            decoration: BoxDecoration(
              border: Border.all(color: C.line),
              borderRadius: BorderRadius.circular(18),
            ),
            child: Row(
              children: [
                const Icon(Icons.shield_outlined, size: 20, color: C.muted),
                const SizedBox(width: 12),
                Expanded(
                  child: Text(web, style: body(13, color: C.muted)),
                ),
              ],
            ),
          ),
        // Which AI chat services each child used today: names only, never what was said.
        if ((live ? aiSummary(kids) : null) case final ai?) ...[
          const SizedBox(height: 14),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
            decoration: BoxDecoration(
              border: Border.all(color: C.line),
              borderRadius: BorderRadius.circular(18),
            ),
            child: Row(
              children: [
                const Icon(Icons.forum_outlined, size: 20, color: C.muted),
                const SizedBox(width: 12),
                Expanded(
                  child: Text(ai, style: body(13, color: C.muted)),
                ),
              ],
            ),
          ),
        ],
        if (demo) ...[
          const SizedBox(height: 14),
          Center(
            child: Pill('Demo data', bg: C.chip, fg: C.soft),
          ),
        ],
      ],
    );
    if (h == null || !h.paired) return list;
    return RefreshIndicator(
      color: C.action,
      onRefresh: () async {
        if (await h.refresh() || !context.mounted) return;
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('No answer from the PC. It may be off or asleep.')));
      },
      child: list,
    );
  }
}

/// Tap on a child's card: lock now, or give time without waiting for a request.
Future<void> _childSheet(BuildContext context, Hub h, Child c) async {
  Future<void> run(BuildContext ctx, Future<void> Function() f, String done) async {
    Navigator.of(ctx).pop();
    final m = ScaffoldMessenger.of(context);
    try {
      await f();
      m.showSnackBar(SnackBar(content: Text(done)));
    } catch (e) {
      m.showSnackBar(SnackBar(content: Text('Couldn\'t reach the PC: $e')));
    }
  }

  await showModalBottomSheet<void>(
    context: context,
    // Taller than the default 9/16 with several PCs and modules: let it grow, then scroll.
    isScrollControlled: true,
    builder: (ctx) => SafeArea(
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.all(16),
              child: Text(c.name, style: display(20, weight: 700)),
            ),
            c.parentLock
                ? ListTile(
                    leading: const Icon(Icons.lock_open),
                    title: const Text('Unlock'),
                    onTap: () => run(ctx, () => h.lock(c, false), 'Unlocking ${c.name}…'),
                  )
                : ListTile(
                    leading: const Icon(Icons.lock_outline),
                    title: const Text('Lock for today'),
                    subtitle: const Text('Until midnight, or until you unlock'),
                    onTap: () => run(ctx, () => h.lock(c, true), 'Locking ${c.name}…'),
                  ),
            for (final m in const [15, 30, 60])
              ListTile(
                leading: const Icon(Icons.more_time),
                title: Text('Give ${hm(m)} more'),
                onTap: () => run(ctx, () => h.grant(c, m), 'Giving ${c.name} ${hm(m)}…'),
              ),
            const SizedBox(height: 8),
          ],
        ),
      ),
    ),
  );
}

/// The "Family PC" chip: pair again, and choose how wake-ups reach this phone.
Future<void> _pcSheet(BuildContext context) async {
  final h = hub;
  final ds = await Push.distributors();
  final cur = await Push.current();
  if (!context.mounted) return;
  await showModalBottomSheet<void>(
    context: context,
    // Taller than the default 9/16 with several PCs and modules: let it grow, then scroll.
    isScrollControlled: true,
    builder: (ctx) => SafeArea(
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.all(16),
              child: Text(h?.name ?? 'Family PC', style: display(20, weight: 700)),
            ),
            // Several PCs (another home, a PC per child): which one is on screen.
            if (hubs.length > 1)
              for (final other in hubs.where((o) => o != h))
                ListTile(
                  leading: const Icon(Icons.computer_outlined),
                  title: Text('Show ${other.name}'),
                  onTap: () {
                    Navigator.of(ctx).pop();
                    selectHub(other);
                  },
                ),
            if (h?.problem case final p?)
              ListTile(
                leading: const Icon(Icons.error_outline),
                title: const Text('Last connection error'),
                subtitle: Text(p, style: body(12, color: C.muted)),
              ),
            ListTile(
              leading: const Icon(Icons.qr_code_scanner),
              title: const Text('Pair again'),
              onTap: () {
                Navigator.of(ctx).pop();
                Navigator.of(context).push(MaterialPageRoute(builder: (_) => const PairScreen()));
              },
            ),
            if (h != null && h.paired) ...[
              ListTile(
                leading: const Icon(Icons.add_to_queue_outlined),
                title: const Text('Add another PC'),
                subtitle: Text('Another home, or a PC of its own', style: body(12, color: C.muted)),
                onTap: () async {
                  Navigator.of(ctx).pop();
                  final n = await Hub.another(hubs);
                  if (!context.mounted) return;
                  await Navigator.of(context).push(MaterialPageRoute(builder: (_) => PairScreen(target: n)));
                  if (n.paired) {
                    hubs.add(n);
                    Push.adopt(n);
                    selectHub(n);
                  }
                },
              ),
              ListTile(
                leading: const Icon(Icons.edit_outlined),
                title: const Text('Rename this PC'),
                onTap: () {
                  Navigator.of(ctx).pop();
                  _rename(context, h);
                },
              ),
              if (h != hubs.first)
                ListTile(
                  leading: const Icon(Icons.link_off),
                  title: Text('Remove ${h.name} from this phone'),
                  onTap: () async {
                    Navigator.of(ctx).pop();
                    final sure = await showDialog<bool>(
                      context: context,
                      builder: (c) => AlertDialog(
                        title: Text('Remove ${h.name}?'),
                        content: const Text(
                          'This phone stops seeing it. To pair it again, run hearthd setup on that PC. '
                          'On the PC, sudo hearthd unpair removes this phone there too.',
                        ),
                        actions: [
                          TextButton(onPressed: () => Navigator.of(c).pop(false), child: const Text('Cancel')),
                          FilledButton(onPressed: () => Navigator.of(c).pop(true), child: const Text('Remove')),
                        ],
                      ),
                    );
                    if (sure != true) return;
                    hubs.remove(h);
                    selectHub(hubs.first);
                    h.forget();
                  },
                ),
            ],
            if (h == null || h.pcProto >= 8)
              ListTile(
                leading: const Icon(Icons.history),
                title: const Text('Activity'),
                onTap: () {
                  Navigator.of(ctx).pop();
                  Navigator.of(context).push(MaterialPageRoute(builder: (_) => const ActivityScreen()));
                },
              ),
            if (modules.isNotEmpty)
              ListTile(
                leading: const Icon(Icons.extension_outlined),
                title: const Text('Modules'),
                onTap: () {
                  Navigator.of(ctx).pop();
                  Navigator.of(context).push(MaterialPageRoute(builder: (_) => const ModulesScreen()));
                },
              ),
            if (ds.isNotEmpty && h != null) ...[
              const Divider(),
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 8, 16, 4),
                child: Text('Notifications while Hearth is closed, through:', style: body(13, color: C.muted)),
              ),
              for (final d in ds)
                ListTile(
                  leading: Icon(d == cur ? Icons.radio_button_checked : Icons.radio_button_unchecked),
                  title: Text(Push.label(d)),
                  subtitle: Text(d, style: body(12, color: C.muted)),
                  onTap: () async {
                    Navigator.of(ctx).pop();
                    if (d != cur) await Push.use(h, d);
                  },
                ),
            ],
            const SizedBox(height: 8),
          ],
        ),
      ),
    ),
  );
}

class _RequestCard extends StatelessWidget {
  const _RequestCard({required this.req});
  final TimeRequest req;

  @override
  Widget build(BuildContext context) {
    return Material(
      color: C.night,
      borderRadius: BorderRadius.circular(22),
      child: InkWell(
        borderRadius: BorderRadius.circular(22),
        onTap: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => RequestScreen(req: req))),
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Avatar(req.child),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text('ASKING NOW', style: body(12, weight: 600, color: C.mint).copyWith(letterSpacing: 0.7)),
                        Text(
                          '${req.child.name} wants ${req.minutes} more minutes',
                          style: display(19, weight: 700, color: Colors.white, height: 1.2),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              Text('“${req.reason}”', style: body(14, color: const Color(0xFFD7DAE8))),
              const SizedBox(height: 12),
              Container(
                constraints: const BoxConstraints(minHeight: 44),
                padding: const EdgeInsets.symmetric(horizontal: 18),
                decoration: BoxDecoration(color: Colors.white, borderRadius: BorderRadius.circular(999)),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text('Answer', style: body(14, weight: 600)),
                    const SizedBox(width: 6),
                    const Icon(Icons.arrow_forward, size: 16, color: C.ink),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// "AI chat today: Mia used chatgpt.com, claude.ai"; null when nobody used one.
String? aiSummary(Iterable<Child> kids) {
  final used = [
    for (final k in kids)
      if (k.ai.isNotEmpty) '${k.name} used ${k.ai.join(', ')}',
  ];
  return used.isEmpty ? null : 'AI chat today: ${used.join(' · ')}';
}

/// One line about web filtering from the children's rules; null if no child has it.
/// What's in force, and what the filter actually stopped today (from the PC's resolver).
String? webSummary(Iterable<rust.Rules> rules, [Iterable<Child> kids = const []]) {
  final all = rules.toList();
  final on = [for (final r in all) ?r.web];
  if (on.isEmpty) return null;
  final who = on.length == all.length
      ? 'Web filtering on'
      : 'Web filtering on for ${on.length} of ${all.length} children';
  final safe = on.every((w) => w.safesearch)
      ? ' · SafeSearch'
      : (on.any((w) => w.safesearch) ? ' · SafeSearch for some' : '');
  final today = {for (final k in kids) ...k.blocked}.toList();
  if (today.isNotEmpty) {
    final more = kids.any((k) => k.blockedN > k.blocked.length) || today.length > 3;
    return '$who$safe · Blocked today: ${today.take(3).join(', ')}${more ? ' and more' : ''}';
  }
  final sites = {for (final w in on) ...w.block}.length;
  return '$who$safe · ${sites == 0
      ? 'no blocked sites'
      : sites == 1
      ? '1 blocked site'
      : '$sites blocked sites'}';
}

Future<void> _rename(BuildContext context, Hub h) async {
  final field = TextEditingController(text: h.name);
  final ok = await showDialog<bool>(
    context: context,
    builder: (c) => AlertDialog(
      title: const Text('Name this PC'),
      content: TextField(
        controller: field,
        autofocus: true,
        maxLength: 30,
        decoration: const InputDecoration(hintText: "Grandma's PC"),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.of(c).pop(false), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.of(c).pop(true), child: const Text('Save')),
      ],
    ),
  );
  if (ok == true && field.text.trim().isNotEmpty) h.rename(field.text);
}
