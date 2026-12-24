import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../model.dart';
import '../src/rust/api.dart' as rust;
import 'widgets.dart';

// ---------- Rules ----------

rust.Rules _copy(
  rust.Rules r, {
  int? school,
  int? weekend,
  String? Function()? schoolWindow,
  String? Function()? weekendWindow,
  List<rust.AppRule>? apps,
  rust.WebRule? Function()? web,
  List<String>? allowed,
  bool? appsOnly,
  bool? teen,
  String? teenFrom,
  List<rust.DayRule>? days,
  String? name,
}) => rust.Rules(
  user: r.user,
  schoolMinutes: school ?? r.schoolMinutes,
  weekendMinutes: weekend ?? r.weekendMinutes,
  schoolWindow: schoolWindow != null ? schoolWindow() : r.schoolWindow,
  weekendWindow: weekendWindow != null ? weekendWindow() : r.weekendWindow,
  apps: apps ?? r.apps,
  web: web != null ? web() : r.web,
  allowed: allowed ?? r.allowed,
  appsOnly: appsOnly ?? r.appsOnly,
  games: r.games,
  teen: teen ?? r.teen,
  teenFrom: teenFrom ?? r.teenFrom,
  webOff: r.webOff,
  days: days ?? r.days,
  name: name ?? r.name,
);

const _weekdays = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];

/// One weekday's rule changed. The school day and weekend fields follow Monday and Saturday:
/// an older PC or phone knows only those.
rust.Rules _withDay(rust.Rules r, int i, {int? minutes, String? Function()? window}) {
  final days = [
    for (final (n, d) in r.days.indexed)
      n == i ? rust.DayRule(minutes: minutes ?? d.minutes, window: window != null ? window() : d.window) : d,
  ];
  return _copy(
    r,
    days: days,
    school: days[0].minutes,
    weekend: days[5].minutes,
    schoolWindow: () => days[0].window,
    weekendWindow: () => days[5].window,
  );
}

/// A rule per weekday, starting from what school days and weekends have now.
rust.Rules _perDay(rust.Rules r, bool on) => _copy(
  r,
  days: on
      ? [
          for (var i = 0; i < 7; i++)
            rust.DayRule(
              minutes: i < 5 ? r.schoolMinutes : r.weekendMinutes,
              window: i < 5 ? r.schoolWindow : r.weekendWindow,
            ),
        ]
      : const [],
);

/// Ready-made lists the PC's resolver downloads (hearth_core::CATEGORIES), in words.
const _categories = [
  ('adult', 'Adult sites'),
  ('gambling', 'Gambling'),
  ('social', 'Social media'),
  ('malware', 'Malware, scams and ads'),
  ('ai', 'AI chatbots'), // protocol 11; an older PC refuses it
];

/// "Always allowed" in the app limit picker (minutes are 0 or more, -1 is "remove").
const _allowed = -2;

final _demoRules = [
  rust.Rules(
    user: 'Mia',
    schoolMinutes: 120,
    weekendMinutes: 180,
    schoolWindow: '07:00-20:30',
    weekendWindow: '08:00-21:30',
    apps: [
      rust.AppRule(app: 'minecraft', minutes: 60),
      rust.AppRule(app: 'org.vinegarhq.Sober', minutes: 0),
    ],
    web: rust.WebRule(
      safesearch: true,
      block: ['tiktok.com', 'roblox.com'],
      categories: [],
      allowOnly: false,
      allow: [],
    ),
    allowed: [],
    appsOnly: false,
    games: [],
    teen: false,
    teenFrom: '',
    webOff: null,
    days: [],
    name: '',
  ),
  rust.Rules(
    user: 'Leo',
    schoolMinutes: 120,
    weekendMinutes: 150,
    schoolWindow: '07:00-20:00',
    weekendWindow: null,
    apps: [],
    web: null,
    allowed: [],
    appsOnly: false,
    games: [],
    teen: false,
    teenFrom: '',
    webOff: null,
    days: [],
    name: '',
  ),
];

class RulesScreen extends StatefulWidget {
  const RulesScreen({super.key});
  @override
  State<RulesScreen> createState() => _RulesScreenState();
}

class _RulesScreenState extends State<RulesScreen> {
  int who = 0;
  final Map<String, rust.Rules> drafts = {}; // edits not yet confirmed by the PC
  Timer? debounce;
  final Map<String, rust.WebRule> _lastWeb = {}; // web rules switched off this session
  Hub? _hub; // for flushing unsent edits when the screen goes away
  String? saving; // user whose edit is waiting to be sent
  final List<rust.Rules> demo = [..._demoRules];

  @override
  void dispose() {
    if (debounce?.isActive ?? false) _flush(_hub!);
    debounce?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final h = hub;
    if (h == null) return _build(null);
    return ListenableBuilder(
      listenable: h,
      builder: (context, _) {
        final n = h.notice;
        if (n != null) {
          h.notice = null;
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(n)));
          });
        }
        return _build(h);
      },
    );
  }

  /// Change a child's rules: on screen at once, sent to the PC a moment later so a row
  /// of taps on + becomes one message.
  void _edit(Hub? h, rust.Rules next) {
    setState(() {
      if (h == null || h.rules.isEmpty) {
        demo[demo.indexWhere((r) => r.user == next.user)] = next;
        return;
      }
      drafts[next.user] = next;
      saving = next.user;
    });
    if (h == null || h.rules.isEmpty) return;
    _hub = h;
    debounce?.cancel();
    debounce = Timer(const Duration(milliseconds: 900), () => _flush(h));
  }

  /// Send every child's pending edit, not only the last one touched.
  Future<void> _flush(Hub h) async {
    final pending = [...drafts.values];
    drafts.clear();
    for (final d in pending) {
      try {
        await h.saveRules(d);
      } catch (e) {
        if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('Not saved: $e')));
      }
    }
    if (mounted) setState(() => saving = null);
  }

  Widget _build(Hub? h) {
    final live = h != null && h.rules.isNotEmpty;
    // Paired but nothing from the PC yet: editing demo rules here would go nowhere.
    if (!live && h != null && h.paired) return const Waiting(title: 'Rules');
    final all = live ? [for (final r in h.rules.values) drafts[r.user] ?? r] : demo;
    final i = who.clamp(0, all.length - 1);
    final r = all[i];
    final (color, tint, ink) = live
        ? h.paletteFor(r.user)
        : (Demo.children[i].color, Demo.children[i].tint, Demo.children[i].ink);
    final status = !live
        ? 'Demo · not connected to a PC'
        : (saving != null
              ? 'Saving…'
              : h.unconfirmed.isEmpty
              ? 'Saved on the family PC'
              : 'Sent · waiting for the PC');
    return ListView(
      physics: const AlwaysScrollableScrollPhysics(), // pull-to-refresh even when short
      padding: const EdgeInsets.fromLTRB(20, 24, 20, 24),
      children: [
        Header(
          over: status,
          title: 'Rules',
          trailing: all.length < 2
              ? null
              : ChildSwitch(
                  names: [for (final x in all) live ? Hub.display(x.user) : x.user],
                  inks: [for (final x in all) live ? h.paletteFor(x.user).$3 : Demo.children[all.indexOf(x)].ink],
                  selected: i,
                  onChanged: (n) => setState(() => who = n),
                ),
        ),
        if (all.length < 2) Text(live ? Hub.display(r.user) : r.user, style: display(18, weight: 700, color: ink)),
        // The family's name for the child, kept on the PC so every phone shows it. An older
        // PC ignores it, so it isn't offered there.
        if (live && h.pcProto >= 12)
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton.icon(
              icon: const Icon(Icons.edit_outlined, size: 18),
              label: Text(r.name.isEmpty ? 'Change the name shown' : 'Shown as ${r.name} · account ${r.user}'),
              style: TextButton.styleFrom(
                foregroundColor: ink,
                padding: EdgeInsets.zero,
                minimumSize: const Size(0, 44),
                textStyle: body(13, weight: 600),
              ),
              onPressed: () async {
                final n = await _ask(
                  'Name for ${r.user}',
                  'Name',
                  Hub.display(r.user),
                  initial: r.name,
                  ok: 'Save',
                  maxLength: 40,
                );
                if (n != null && n.trim() != r.name) _edit(h, _copy(r, name: n.trim()));
              },
            ),
          ),
        const SizedBox(height: 16),
        // An older PC ignores it, so it isn't offered there.
        if (h == null || h.pcProto >= 10) ...[
          _section('Teen mode', [
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              value: r.teen,
              onChanged: (v) => _edit(h, _copy(r, teen: v)),
              activeTrackColor: const Color(0xFF1F9A8A),
              title: Text('${live ? Hub.display(r.user) : r.user} manages their own time', style: body(15)),
              subtitle: Text(
                'Daily time and app limits only warn; they set their own goal. Allowed hours and '
                'your lock still apply. You see totals only: no apps, sites or alerts.',
                style: body(12, color: C.muted),
              ),
            ),
            if (!r.teen)
              ListTile(
                contentPadding: EdgeInsets.zero,
                title: Text('Switch on by itself', style: body(15)),
                subtitle: Text(
                  r.teenFrom.isEmpty ? 'Not set · for example the month they turn 13' : 'From ${_month(r.teenFrom)}',
                  style: body(12, color: C.muted),
                ),
                trailing: r.teenFrom.isEmpty
                    ? const Icon(Icons.event_outlined)
                    : IconButton(
                        icon: const Icon(Icons.close),
                        tooltip: 'Clear the date',
                        onPressed: () => _edit(h, _copy(r, teenFrom: '')),
                      ),
                onTap: () async {
                  final now = DateTime.now();
                  final d = await showDatePicker(
                    context: context,
                    helpText: 'Teen mode from (the month counts)',
                    initialDate: DateTime(now.year + 1, now.month),
                    firstDate: DateTime(now.year, now.month),
                    lastDate: DateTime(now.year + 18),
                    initialDatePickerMode: DatePickerMode.year,
                  );
                  if (d != null) {
                    _edit(h, _copy(r, teenFrom: '${d.year}-${d.month.toString().padLeft(2, '0')}'));
                  }
                },
              ),
          ]),
          const SizedBox(height: 14),
        ],
        _section(r.teen ? 'Suggested time a day' : 'Screen time a day', [
          if (r.days.length == 7)
            for (final (i, d) in r.days.indexed) ...[
              if (i > 0) const SizedBox(height: 12),
              _stepper(_weekdays[i], d.minutes, (v) => _edit(h, _withDay(r, i, minutes: v))),
            ]
          else ...[
            _stepper('School days', r.schoolMinutes, (v) => _edit(h, _copy(r, school: v))),
            const SizedBox(height: 12),
            _stepper('Weekends', r.weekendMinutes, (v) => _edit(h, _copy(r, weekend: v))),
          ],
          // An older PC ignores per-day rules, so they aren't offered there.
          if (h == null || h.pcProto >= 12)
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              value: r.days.length == 7,
              onChanged: (v) => _edit(h, _perDay(r, v)),
              activeTrackColor: const Color(0xFF1F9A8A),
              title: Text('Different each day', style: body(15)),
              subtitle: Text(
                'Time and allowed hours per weekday, for example less on a training day',
                style: body(12, color: C.muted),
              ),
            ),
        ]),
        const SizedBox(height: 14),
        _section('Allowed hours', [
          if (r.days.length == 7)
            for (final (i, d) in r.days.indexed) ...[
              if (i > 0) const SizedBox(height: 12),
              _window(_weekdays[i], d.window, color, (w) => _edit(h, _withDay(r, i, window: () => w))),
            ]
          else ...[
            _window('School days', r.schoolWindow, color, (w) => _edit(h, _copy(r, schoolWindow: () => w))),
            const SizedBox(height: 12),
            _window('Weekends', r.weekendWindow, color, (w) => _edit(h, _copy(r, weekendWindow: () => w))),
          ],
          const SizedBox(height: 6),
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              for (final t in ['00', '06', '12', '18', '24']) Text(t, style: body(11, color: C.muted)),
            ],
          ),
        ]),
        const SizedBox(height: 14),
        _section('Apps', [
          if (r.apps.isEmpty && r.allowed.isEmpty)
            Text('No app limits. Time in every app counts toward the daily total.', style: body(14, color: C.muted)),
          for (final (n, a) in r.apps.indexed) ...[
            if (n > 0) const Divider(height: 1, color: Color(0xFFEEEFF5)),
            _row(
              appName(a.app),
              ActionChip(
                label: Text(a.minutes == 0 ? 'Blocked' : '${hm(a.minutes)} a day'),
                labelStyle: body(13, weight: 600, color: a.minutes == 0 ? Colors.white : ink),
                backgroundColor: a.minutes == 0 ? C.ink : tint,
                side: BorderSide.none,
                shape: const StadiumBorder(),
                tooltip: 'Change the limit for ${appName(a.app)}',
                onPressed: () => _appLimit(h, r, a.app, a.minutes),
              ),
            ),
          ],
          for (final a in r.allowed) ...[
            if (r.apps.isNotEmpty || a != r.allowed.first) const Divider(height: 1, color: Color(0xFFEEEFF5)),
            _row(
              appName(a),
              ActionChip(
                label: const Text('Always allowed'),
                labelStyle: body(13, weight: 600, color: ink),
                backgroundColor: Colors.white,
                side: BorderSide(color: tint, width: 2),
                shape: const StadiumBorder(),
                tooltip: 'Change the limit for ${appName(a)}',
                onPressed: () => _appLimit(h, r, a, _allowed),
              ),
            ),
          ],
          // An older PC ignores it, so it isn't offered there.
          if (r.allowed.isNotEmpty && (h == null || h.pcProto >= 7)) ...[
            const Divider(height: 1, color: Color(0xFFEEEFF5)),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              value: r.appsOnly,
              onChanged: (v) => _edit(h, _copy(r, appsOnly: v)),
              activeTrackColor: const Color(0xFF1F9A8A),
              title: Text('Only always-allowed apps', style: body(15)),
              subtitle: Text('All day: every other app closes, even with time left', style: body(12, color: C.muted)),
            ),
          ],
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton(
              onPressed: () => _addApp(h, r),
              style: TextButton.styleFrom(
                foregroundColor: ink,
                padding: EdgeInsets.zero,
                minimumSize: const Size(0, 44),
                textStyle: body(14, weight: 600),
              ),
              child: const Text('+ Add an app'),
            ),
          ),
        ]),
        const SizedBox(height: 14),
        _section('Web', [
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            value: r.web != null,
            onChanged: (on) {
              // Off sends no web rule; the PC keeps the old one (webOff) so turning it back on
              // restores every blocked site. _lastWeb covers PCs older than 0.2.3.
              if (!on) {
                if (r.web != null) _lastWeb[r.user] = r.web!;
                return _edit(h, _copy(r, web: () => null));
              }
              final back =
                  _lastWeb.remove(r.user) ??
                  r.webOff ??
                  rust.WebRule(
                    safesearch: true,
                    block: const [],
                    categories: const [],
                    allowOnly: false,
                    allow: const [],
                  );
              _edit(h, _copy(r, web: () => back));
            },
            activeTrackColor: const Color(0xFF1F9A8A),
            title: Text('Filter websites', style: body(15)),
            subtitle: Text('Blocks sites below and secure DNS tricks', style: body(12, color: C.muted)),
          ),
          if (r.web case final w?) ...[
            const Divider(height: 1, color: Color(0xFFEEEFF5)),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              value: w.safesearch,
              onChanged: (v) => _edit(
                h,
                _copy(
                  r,
                  web: () => rust.WebRule(
                    safesearch: v,
                    block: w.block,
                    categories: w.categories,
                    allowOnly: w.allowOnly,
                    allow: w.allow,
                  ),
                ),
              ),
              activeTrackColor: const Color(0xFF1F9A8A),
              title: Text('SafeSearch', style: body(15)),
              subtitle: Text('Google, YouTube, Bing, DuckDuckGo', style: body(12, color: C.muted)),
            ),
            // An older PC ignores allowlist mode, so it isn't offered there.
            if (h == null || h.pcProto >= 7) ...[
              const Divider(height: 1, color: Color(0xFFEEEFF5)),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                value: w.allowOnly,
                onChanged: (v) => _edit(
                  h,
                  _copy(
                    r,
                    web: () => rust.WebRule(
                      safesearch: w.safesearch,
                      block: w.block,
                      categories: w.categories,
                      allowOnly: v,
                      allow: w.allow,
                    ),
                  ),
                ),
                activeTrackColor: const Color(0xFF1F9A8A),
                title: Text('Only allowed sites', style: body(15)),
                subtitle: Text('Everything else is blocked. For young children.', style: body(12, color: C.muted)),
              ),
            ],
            if (w.allowOnly) ...[
              const Divider(height: 1, color: Color(0xFFEEEFF5)),
              const SizedBox(height: 10),
              Text('Allowed sites', style: body(15)),
              const SizedBox(height: 4),
              Text(
                'A site may need others for its pictures or videos: they show under "Blocked today" on Today.',
                style: body(12, color: C.muted),
              ),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  for (final d in w.allow)
                    InputChip(
                      label: Text(d),
                      labelStyle: body(13, weight: 500),
                      deleteButtonTooltipMessage: 'Stop allowing $d',
                      onDeleted: () {
                        _edit(
                          h,
                          _copy(
                            r,
                            web: () => rust.WebRule(
                              safesearch: w.safesearch,
                              block: w.block,
                              categories: w.categories,
                              allowOnly: w.allowOnly,
                              allow: [...w.allow]..remove(d),
                            ),
                          ),
                        );
                        _undo('$d no longer allowed', () => _edit(h, r));
                      },
                    ),
                  ActionChip(
                    avatar: const Icon(Icons.add, size: 18),
                    label: const Text('Allow a site'),
                    onPressed: () => _addSite(h, r, w, allow: true),
                  ),
                ],
              ),
            ],
            // An older PC ignores categories, so they aren't offered there.
            if (!w.allowOnly && (h == null || h.pcProto >= 6)) ...[
              const Divider(height: 1, color: Color(0xFFEEEFF5)),
              const SizedBox(height: 10),
              Text('Block whole categories', style: body(15)),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  for (final (c, label) in _categories.where((e) => e.$1 != 'ai' || h == null || h.pcProto >= 11))
                    FilterChip(
                      label: Text(label),
                      labelStyle: body(13, weight: 500),
                      selected: w.categories.contains(c),
                      onSelected: (on) => _edit(
                        h,
                        _copy(
                          r,
                          web: () => rust.WebRule(
                            safesearch: w.safesearch,
                            block: w.block,
                            categories: [
                              for (final x in w.categories)
                                if (x != c) x,
                              if (on) c,
                            ],
                            allowOnly: w.allowOnly,
                            allow: w.allow,
                          ),
                        ),
                      ),
                    ),
                ],
              ),
              const SizedBox(height: 10),
            ],
            if (!w.allowOnly) ...[
              const Divider(height: 1, color: Color(0xFFEEEFF5)),
              const SizedBox(height: 10),
              Text('Blocked sites', style: body(15)),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  for (final d in w.block)
                    InputChip(
                      label: Text(d),
                      labelStyle: body(13, weight: 500),
                      deleteButtonTooltipMessage: 'Unblock $d',
                      onDeleted: () {
                        _edit(
                          h,
                          _copy(
                            r,
                            web: () => rust.WebRule(
                              safesearch: w.safesearch,
                              block: [...w.block]..remove(d),
                              categories: w.categories,
                              allowOnly: w.allowOnly,
                              allow: w.allow,
                            ),
                          ),
                        );
                        _undo('$d unblocked', () => _edit(h, r));
                      },
                    ),
                  ActionChip(
                    avatar: const Icon(Icons.add, size: 18),
                    label: const Text('Block a site'),
                    onPressed: () => _addSite(h, r, w),
                  ),
                ],
              ),
            ],
          ],
        ]),
        // Two homes (or a PC each): the same child's rules on another PC, in one tap.
        if (live)
          for (final other in hubs.where((o) => o != h && o.rules.containsKey(r.user)))
            Align(
              alignment: Alignment.centerLeft,
              child: TextButton.icon(
                icon: const Icon(Icons.copy_all_outlined),
                label: Text('Copy ${Hub.display(r.user)}\'s rules to ${other.name}'),
                onPressed: () async {
                  // That PC's own games list stays its own (the PC ignores it on save).
                  await other.saveRules(_copy(r));
                  if (mounted) {
                    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('Sent to ${other.name}')));
                  }
                },
              ),
            ),
      ],
    );
  }

  /// `current`: daily minutes, 0 = blocked, [_allowed] = always allowed.
  Future<void> _appLimit(Hub? h, rust.Rules r, String app, int current) async {
    final choices = [
      (30, '30 min a day'),
      (60, '1 h a day'),
      (120, '2 h a day'),
      (0, 'Blocked'),
      // An older PC ignores the list, so it isn't offered there.
      if (h == null || h.pcProto >= 4) (_allowed, 'Always allowed: stays open when time is up'),
      (-1, 'Remove limit'),
    ];
    final pick = await showModalBottomSheet<int>(
      context: context,
      builder: (ctx) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Padding(
              padding: const EdgeInsets.all(16),
              child: Text(appName(app), style: display(20, weight: 700)),
            ),
            for (final (m, label) in choices)
              ListTile(title: Text(label), selected: m == current, onTap: () => Navigator.of(ctx).pop(m)),
          ],
        ),
      ),
    );
    if (pick == null || pick == current) return;
    final apps = [
      for (final x in r.apps)
        if (x.app != app) x,
      if (pick >= 0) rust.AppRule(app: app, minutes: pick),
    ];
    final allowed = [
      for (final x in r.allowed)
        if (x != app) x,
      if (pick == _allowed) app,
    ];
    _edit(h, _copy(r, apps: apps, allowed: allowed));
    if (pick == -1) _undo('Limit on ${appName(app)} removed', () => _edit(h, r));
  }

  /// Snackbar with Undo for changes that take something away.
  /// ponytail: Undo puts back the whole rule set from before, so another edit made within the
  /// snackbar's few seconds is undone too.
  void _undo(String message, VoidCallback undo) {
    if (!mounted) return;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(
        SnackBar(
          content: Text(message),
          // Flutter keeps a snackbar with an action until dismissed; Undo must time out,
          // since it restores the whole rule set and would undo later edits too.
          persist: false,
          action: SnackBarAction(label: 'Undo', onPressed: undo),
        ),
      );
  }

  /// Clear an allowed-hours window (any time), with Undo.
  void _clearWindow(String label, String window, ValueChanged<String?> set) {
    set(null);
    _undo('$label: any time now', () => set(window));
  }

  Future<String?> _ask(
    String title,
    String label,
    String hint, {
    String initial = '',
    String ok = 'Add',
    int? maxLength,
  }) {
    final field = TextEditingController(text: initial);
    return showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(title),
        content: TextField(
          controller: field,
          autofocus: true,
          autocorrect: false,
          maxLength: maxLength,
          decoration: InputDecoration(labelText: label, hintText: hint, border: const OutlineInputBorder()),
          onSubmitted: (v) => Navigator.of(ctx).pop(v),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.of(ctx).pop(field.text), child: Text(ok)),
        ],
      ),
    );
  }

  /// Steam games from the PC's list (and "All games"), apps the child's phone has reported
  /// this week (`phone:<name>`, limited on the phone by Hearth Kid), and the desktop apps on
  /// the PC (asked for now; they arrive while the list is open). Anything else, or with an
  /// older PC, by its desktop app ID.
  Future<void> _addApp(Hub? h, rust.Rules r) async {
    final taken = {...r.apps.map((a) => a.app), ...r.allowed};
    final phone = [
      for (final a in h?.history[r.user]?.apps ?? const <rust.AppUse>[])
        if (a.app.startsWith('phone:')) (a.app, appName(a.app)),
    ];
    final games = [
      if (r.games.isNotEmpty) ('games', 'All games together'),
      for (final g in r.games) (g.id, g.name),
      ...phone,
    ].where((g) => !taken.contains(g.$1)).toList();
    final asks = h != null && h.rules.isNotEmpty && h.pcProto >= 12;
    if (asks) {
      h.requestApps(r.user).catchError((Object e) => debugPrint('hearth: app list not asked for: $e'));
    }
    String? id;
    if (games.isNotEmpty || asks) {
      id = await showModalBottomSheet<String>(
        context: context,
        isScrollControlled: true,
        builder: (ctx) => SafeArea(
          child: ConstrainedBox(
            constraints: BoxConstraints(maxHeight: MediaQuery.of(ctx).size.height * 0.75),
            child: ListenableBuilder(
              listenable: h ?? ValueNotifier(0),
              builder: (ctx, _) {
                final desktop = [
                  for (final g in h?.installed[r.user] ?? const <rust.Game>[])
                    if (!taken.contains(g.id)) (g.id, g.name),
                ];
                return ListView(
                  shrinkWrap: true,
                  children: [
                    for (final g in games)
                      ListTile(
                        leading: Icon(g.$1.startsWith('phone:') ? Icons.phone_android : Icons.sports_esports_outlined),
                        title: Text(g.$2),
                        onTap: () => Navigator.of(ctx).pop(g.$1),
                      ),
                    for (final g in desktop)
                      ListTile(
                        leading: const Icon(Icons.apps_outlined),
                        title: Text(g.$2),
                        subtitle: Text(g.$1, style: body(12, color: C.muted)),
                        onTap: () => Navigator.of(ctx).pop(g.$1),
                      ),
                    if (asks && !h.installedDone.contains(r.user))
                      const ListTile(
                        leading: SizedBox(width: 24, height: 24, child: CircularProgressIndicator(strokeWidth: 2)),
                        title: Text('Asking the PC for its apps…'),
                      ),
                    ListTile(
                      leading: const Icon(Icons.edit_outlined),
                      title: const Text('Another app…'),
                      onTap: () => Navigator.of(ctx).pop(''),
                    ),
                  ],
                );
              },
            ),
          ),
        ),
      );
      if (id == null) return;
    }
    if (id == null || id.isEmpty) id = (await _ask('Add an app', 'App ID on the PC', 'org.mozilla.firefox'))?.trim();
    if (id == null || id.isEmpty || r.apps.any((a) => a.app == id) || r.allowed.contains(id)) return;
    _edit(
      h,
      _copy(
        r,
        apps: [
          ...r.apps,
          rust.AppRule(app: id, minutes: 60),
        ],
      ),
    );
  }

  Future<void> _addSite(Hub? h, rust.Rules r, rust.WebRule w, {bool allow = false}) async {
    var d = (await _ask(allow ? 'Allow a site' : 'Block a site', 'Website', 'example.com'))?.trim().toLowerCase();
    if (d == null || d.isEmpty) return;
    d = d.replaceFirst(RegExp(r'^https?://'), '').replaceFirst(RegExp(r'^www\.'), '').split('/').first;
    if ((allow ? w.allow : w.block).contains(d)) return;
    _edit(
      h,
      _copy(
        r,
        web: () => rust.WebRule(
          safesearch: w.safesearch,
          block: allow ? w.block : [...w.block, d!],
          categories: w.categories,
          allowOnly: w.allowOnly,
          allow: allow ? [...w.allow, d!] : w.allow,
        ),
      ),
    );
  }

  Widget _section(String title, List<Widget> children) => Panel(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(title, style: display(18, weight: 700)),
        const SizedBox(height: 10),
        ...children,
      ],
    ),
  );

  Widget _row(String label, Widget trailing) => ConstrainedBox(
    constraints: const BoxConstraints(minHeight: 48),
    child: Row(
      children: [
        Expanded(child: Text(label, style: body(15))),
        trailing,
      ],
    ),
  );

  Widget _stepper(String label, int value, ValueChanged<int> set) => Row(
    children: [
      Expanded(child: Text(label, style: body(15))),
      IconButton.filledTonal(
        tooltip: '15 minutes less, $label',
        onPressed: value >= 15 ? () => set(value - 15) : null,
        icon: const Icon(Icons.remove),
        style: IconButton.styleFrom(
          backgroundColor: const Color(0xFFEEEFF5),
          foregroundColor: C.ink,
          minimumSize: const Size(44, 44),
        ),
      ),
      SizedBox(
        width: 72,
        child: Text(value == 0 ? 'Blocked' : hm(value), textAlign: TextAlign.center, style: body(17, weight: 600)),
      ),
      IconButton.filledTonal(
        tooltip: '15 minutes more, $label',
        onPressed: value <= 1440 - 15 ? () => set(value + 15) : null,
        icon: const Icon(Icons.add),
        style: IconButton.styleFrom(
          backgroundColor: const Color(0xFFEEEFF5),
          foregroundColor: C.ink,
          minimumSize: const Size(44, 44),
        ),
      ),
    ],
  );

  static double _hours(String hhmm) {
    final p = hhmm.split(':');
    return int.parse(p[0]) + int.parse(p[1]) / 60;
  }

  static String _fmt(TimeOfDay t) => '${t.hour.toString().padLeft(2, '0')}:${t.minute.toString().padLeft(2, '0')}';

  /// Tap to change: pick a start and an end, or clear to allow any time.
  Widget _window(String label, String? window, Color color, ValueChanged<String?> set) {
    var parts = window?.split('-');
    // From the PC, but don't let one malformed value take the whole screen down.
    if (parts != null && (parts.length != 2 || !parts.every(RegExp(r'^\d{1,2}:\d{2}$').hasMatch))) parts = null;
    final from = parts == null ? 0.0 : _hours(parts[0]), to = parts == null ? 24.0 : _hours(parts[1]);
    return InkWell(
      borderRadius: BorderRadius.circular(8),
      onTap: () async {
        // With hours set, offer "any time" too (long-press does it directly, but can't be found).
        if (window != null) {
          final clear = await showModalBottomSheet<bool>(
            context: context,
            builder: (ctx) => SafeArea(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  ListTile(
                    leading: const Icon(Icons.schedule),
                    title: const Text('Change the hours'),
                    onTap: () => Navigator.of(ctx).pop(false),
                  ),
                  ListTile(
                    leading: const Icon(Icons.all_inclusive),
                    title: const Text('Allow any time'),
                    onTap: () => Navigator.of(ctx).pop(true),
                  ),
                ],
              ),
            ),
          );
          if (clear == null || !mounted) return;
          if (clear) return _clearWindow(label, window, set);
        }
        TimeOfDay t(String s) => TimeOfDay(hour: int.parse(s.split(':')[0]), minute: int.parse(s.split(':')[1]));
        final start = await showTimePicker(
          context: context,
          helpText: '$label: allowed from',
          initialTime: parts == null ? const TimeOfDay(hour: 7, minute: 0) : t(parts[0]),
        );
        if (start == null || !mounted) return;
        final end = await showTimePicker(
          context: context,
          helpText: '$label: allowed until',
          initialTime: parts == null ? const TimeOfDay(hour: 20, minute: 0) : t(parts[1]),
        );
        if (end == null) return;
        if (end.hour * 60 + end.minute <= start.hour * 60 + start.minute) {
          if (mounted) {
            ScaffoldMessenger.of(context)
                .showSnackBar(const SnackBar(content: Text('The end has to be after the start, on the same day.')));
          }
          return;
        }
        set('${_fmt(start)}-${_fmt(end)}');
      },
      onLongPress: window == null ? null : () => _clearWindow(label, window, set),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Expanded(child: Text(label, style: body(14))),
                Text(window == null ? 'Any time' : window.replaceFirst('-', ' – '), style: body(14, weight: 600)),
              ],
            ),
            const SizedBox(height: 6),
            LayoutBuilder(
              builder: (_, box) => Container(
                height: 10,
                decoration: BoxDecoration(color: const Color(0xFFEEEFF5), borderRadius: BorderRadius.circular(5)),
                child: Stack(
                  children: [
                    Positioned(
                      left: box.maxWidth * from / 24,
                      width: box.maxWidth * (to - from) / 24,
                      top: 0,
                      bottom: 0,
                      child: Container(
                        decoration: BoxDecoration(color: color, borderRadius: BorderRadius.circular(5)),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// "2027-03" -> "March 2027".
String _month(String ym) {
  const names = [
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
  final p = ym.split('-');
  final m = p.length == 2 ? int.tryParse(p[1]) : null;
  return m == null || m < 1 || m > 12 ? ym : '${names[m - 1]} ${p[0]}';
}
