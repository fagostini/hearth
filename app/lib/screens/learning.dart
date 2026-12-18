import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../modules.dart';
import '../push.dart';
import 'widgets.dart';

/// The learning module's last state from the PC: {tasks, log, minutes, drill, earn, week}.
final learningState = ValueNotifier<Map<String, dynamic>?>(null);

void onLearning(Hub hub, int v, Object? payload) {
  if (payload is Map && payload['state'] is Map) {
    learningState.value = Map<String, dynamic>.from(payload['state'] as Map);
  }
  if (payload is Map && payload['digest'] is List) {
    final lines = [
      for (final w in (payload['digest'] as List).cast<Map>()) '${Hub.display('${w['user']}')}: ${weekText(w)}',
    ];
    Push.learning('Learning this week', lines.join('\n'));
  }
}

/// One child's last 7 days: "95 min learning (40 reading) · 3 tasks done · 14 of 20 words known · stuck on 7 × 8".
String weekText(Map w) {
  final stuck = (w['stuck'] as List? ?? const []);
  return [
    '${w['minutes']} min learning${(w['reading'] as int? ?? 0) > 0 ? ' (${w['reading']} reading)' : ''}',
    if ((w['tasks'] as int? ?? 0) > 0) '${w['tasks']} ${w['tasks'] == 1 ? 'task' : 'tasks'} done',
    if ((w['cards'] as int? ?? 0) > 0) '${w['known']} of ${w['cards']} words known',
    if (stuck.isNotEmpty) 'stuck on ${stuck.join(', ')}',
  ].join(' · ');
}

/// Family PC → Modules → Learning: homework tasks per child (with a reward in minutes), word
/// lists to practise, and what they practised or read today.
class LearningScreen extends StatefulWidget {
  const LearningScreen({super.key});

  @override
  State<LearningScreen> createState() => _LearningScreenState();
}

class _LearningScreenState extends State<LearningScreen> {
  HearthModule get _m => modules.firstWhere((m) => m.id == 'learning');

  void _send(Object payload) =>
      hub?.sendModule(_m, 1, payload).catchError((Object e) => debugPrint('hearth: learning: $e'));

  @override
  void initState() {
    super.initState();
    _send({'get': true});
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('Learning'), backgroundColor: C.ground),
    body: ValueListenableBuilder(valueListenable: learningState, builder: (_, s, _) => _body(s)),
  );

  Widget _body(Map<String, dynamic>? s) {
    if (s == null) {
      return Center(
        child: Text('Waiting for the PC…', style: body(14, color: C.muted)),
      );
    }
    final tasks = (s['tasks'] as List? ?? const []).cast<Map>();
    final log = (s['log'] as List? ?? const []).cast<Map>();
    final minutes = Map<String, dynamic>.from(s['minutes'] as Map? ?? const {});
    final drill = (s['drill'] as List? ?? const []).cast<Map>();
    final earn = Map<String, dynamic>.from(s['earn'] as Map? ?? const {});
    final week = {for (final w in (s['week'] as List? ?? const []).cast<Map>()) '${w['user']}': w};
    final users = {...?hub?.rules.keys, ...tasks.map((t) => '${t['user']}')}.toList()..sort();
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        for (final u in users) ...[
          Panel(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(Hub.display(u), style: display(18, weight: 700)),
                Text('${minutes[u] ?? 0} min learning today', style: body(13, color: C.muted)),
                if (week[u] != null) Text('This week: ${weekText(week[u]!)}', style: body(13, color: C.muted)),
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  leading: const Icon(Icons.savings_outlined),
                  title: Text(switch (earn[u]) {
                    final Map e => 'Every ${e['per']} min learning earns ${e['gives']} min, up to ${e['cap']} a day',
                    _ => 'Learning earns no screen time',
                  }),
                  subtitle: earn[u] is Map ? Text('${(earn[u] as Map)['today']} min earned today') : null,
                  trailing: const Icon(Icons.edit_outlined),
                  onTap: () => _earn(u, earn[u] as Map?),
                ),
                const SizedBox(height: 8),
                for (final t in tasks.where((t) => t['user'] == u))
                  ListTile(
                    contentPadding: EdgeInsets.zero,
                    leading: Icon(
                      t['done'] == true ? Icons.check_circle : Icons.radio_button_unchecked,
                      semanticLabel: t['done'] == true ? 'Done' : 'Not done yet',
                    ),
                    title: Text('${t['text']}'),
                    subtitle: switch ((t['done'] == true, t['minutes'] as int? ?? 0)) {
                      (true, 0) => const Text('Done today'),
                      (true, final m) => Text('Done today · earned $m min'),
                      (false, 0) => null,
                      (false, final m) => Text('+$m min when done'),
                    },
                    trailing: IconButton(
                      icon: const Icon(Icons.delete_outline),
                      tooltip: 'Remove',
                      onPressed: () => _send({'del': t['id']}),
                    ),
                  ),
                for (final d in drill.where((d) => d['user'] == u))
                  ListTile(
                    contentPadding: EdgeInsets.zero,
                    leading: const Icon(Icons.style_outlined),
                    title: Text('${d['list']}'),
                    subtitle: Text(
                      '${d['mastered']} of ${d['cards']} known · ${d['due']} to practise'
                      '${(d['stuck'] as List? ?? const []).isEmpty ? '' : '\nStuck on: ${(d['stuck'] as List).join(', ')}'}',
                    ),
                    trailing: IconButton(
                      icon: const Icon(Icons.delete_outline),
                      tooltip: 'Remove list',
                      onPressed: () => _send({
                        'droplist': {'user': u, 'list': d['list']},
                      }),
                    ),
                  ),
                for (final e in log.where((e) => e['user'] == u))
                  Text(switch (e['kind']) {
                    'reading' => 'Read ${e['minutes']} min${'${e['detail']}'.isEmpty ? '' : ': ${e['detail']}'}',
                    'drill' => 'Practised words: ${e['detail']} (${e['minutes']} min)',
                    _ => '${appName('${e['app']}')}: ${e['minutes']} min ${e['kind']}',
                  }, style: body(13, color: C.muted)),
                Wrap(
                  children: [
                    TextButton.icon(
                      icon: const Icon(Icons.add),
                      label: const Text('Add homework'),
                      onPressed: () => _add(u),
                    ),
                    TextButton.icon(
                      icon: const Icon(Icons.style_outlined),
                      label: const Text('Add words'),
                      onPressed: () => _words(u),
                    ),
                  ],
                ),
              ],
            ),
          ),
          const SizedBox(height: 12),
        ],
      ],
    );
  }

  /// The earn rule: every `per` learning minutes earn `gives` screen minutes, `cap` a day.
  Future<void> _earn(String user, Map? now) async {
    var per = now?['per'] as int? ?? 10, gives = now?['gives'] as int? ?? 10, cap = now?['cap'] as int? ?? 30;
    Widget chips(String label, List<int> values, int pick, void Function(int) set) => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(label, style: body(13, color: C.muted)),
        Wrap(
          spacing: 6,
          children: [
            for (final v in values) ChoiceChip(label: Text('$v min'), selected: pick == v, onSelected: (_) => set(v)),
          ],
        ),
      ],
    );
    final on = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, set) => AlertDialog(
          title: Text('${Hub.display(user)} earns by learning'),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              chips('Every', [10, 15, 20, 30], per, (v) => set(() => per = v)),
              chips('of learning earns', [5, 10, 15, 30], gives, (v) => set(() => gives = v)),
              chips('Up to, per day', [15, 30, 60], cap, (v) => set(() => cap = v)),
              const SizedBox(height: 8),
              Text(
                'Learning is the drill, the reading log and learning apps. Reading minutes are typed by your child.',
                style: body(12, color: C.muted),
              ),
            ],
          ),
          actions: [
            if (now != null) TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: const Text('Turn off')),
            FilledButton(onPressed: () => Navigator.of(ctx).pop(true), child: const Text('Save')),
          ],
        ),
      ),
    );
    if (on == null) return;
    _send({
      'earn': {'user': user, 'per': on ? per : 0, 'gives': gives, 'cap': cap},
    });
  }

  /// A word list: one card per line, "word" (spelling) or "question = answer"; or a times table.
  Future<void> _words(String user) async {
    final name = TextEditingController();
    final text = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('Words for ${Hub.display(user)}'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              TextField(
                controller: name,
                maxLength: 60,
                decoration: const InputDecoration(labelText: 'List', hintText: 'Spelling list 4'),
              ),
              TextField(
                controller: text,
                minLines: 4,
                maxLines: 10,
                decoration: const InputDecoration(
                  labelText: 'One per line',
                  hintText: 'necessary\nrhythm\nhund = dog',
                  helperText: 'A word to spell, or question = answer',
                ),
              ),
              const SizedBox(height: 12),
              Text('Or a times table:', style: body(13, color: C.muted)),
              Wrap(
                spacing: 6,
                children: [
                  for (var n = 2; n <= 12; n++)
                    ActionChip(
                      label: Text('$n'),
                      onPressed: () {
                        name.text = 'Times table $n';
                        text.text = [for (var k = 1; k <= 10; k++) '$k × $n = ${k * n}'].join('\n');
                      },
                    ),
                ],
              ),
            ],
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.of(ctx).pop(true), child: const Text('Add')),
        ],
      ),
    );
    final items = [
      for (final line in text.text.split('\n').map((l) => l.trim()).where((l) => l.isNotEmpty).take(100))
        line.contains('=')
            ? [line.substring(0, line.indexOf('=')).trim(), line.substring(line.indexOf('=') + 1).trim()]
            : [line, ''],
    ];
    if (ok == true && name.text.trim().isNotEmpty && items.isNotEmpty) {
      _send({
        'words': {'user': user, 'list': name.text.trim(), 'items': items},
      });
    }
  }

  Future<void> _add(String user) async {
    final text = TextEditingController();
    var reward = 0;
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, set) => AlertDialog(
          title: Text('Homework for ${Hub.display(user)}'),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              TextField(
                controller: text,
                autofocus: true,
                maxLength: 200,
                decoration: const InputDecoration(labelText: 'Task', hintText: 'Spelling list 4'),
              ),
              Wrap(
                spacing: 8,
                children: [
                  for (final m in [0, 10, 15, 30])
                    ChoiceChip(
                      label: Text(m == 0 ? 'No reward' : '+$m min'),
                      selected: reward == m,
                      onSelected: (_) => set(() => reward = m),
                    ),
                ],
              ),
            ],
          ),
          actions: [
            TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: const Text('Cancel')),
            FilledButton(onPressed: () => Navigator.of(ctx).pop(true), child: const Text('Add')),
          ],
        ),
      ),
    );
    if (ok == true && text.text.trim().isNotEmpty) {
      _send({
        'add': {'user': user, 'text': text.text.trim(), 'minutes': reward},
      });
    }
  }
}
