import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../modules.dart';
import '../push.dart';
import 'widgets.dart';

/// The tutor module's last state from the PC: {children: {user: {topics, level}}, log: [...]}.
final tutorState = ValueNotifier<Map<String, dynamic>?>(null);

void onTutor(Hub hub, int v, Object? payload) {
  if (payload is! Map) return;
  if (payload['state'] is Map) tutorState.value = Map<String, dynamic>.from(payload['state'] as Map);
  if (payload['flag'] case {'user': final String u, 'kind': final String k}) {
    final who = Hub.display(u);
    Push.learning(
      'Tutor',
      k == 'worry'
          ? '$who asked the tutor about something worrying. Read it in Family PC → Modules → Tutor.'
          : '$who asked the tutor about something outside their topics.',
    );
  }
}

/// Family PC → Modules → Tutor: per child the topics it may cover and a level, and every
/// question and answer (30 days on the PC).
class TutorScreen extends StatefulWidget {
  const TutorScreen({super.key});

  @override
  State<TutorScreen> createState() => _TutorScreenState();
}

class _TutorScreenState extends State<TutorScreen> {
  HearthModule get _m => modules.firstWhere((m) => m.id == 'tutor');

  void _send(Object payload) =>
      hub?.sendModule(_m, 1, payload).catchError((Object e) => debugPrint('hearth: tutor: $e'));

  @override
  void initState() {
    super.initState();
    _send({'get': true});
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('Tutor'), backgroundColor: C.ground),
    body: ValueListenableBuilder(valueListenable: tutorState, builder: (_, s, _) => _body(s)),
  );

  Widget _body(Map<String, dynamic>? s) {
    if (s == null) {
      return Center(
        child: Text('Waiting for the PC…', style: body(14, color: C.muted)),
      );
    }
    final kids = Map<String, dynamic>.from(s['children'] as Map? ?? const {});
    final log = (s['log'] as List? ?? const []).cast<Map>();
    final users = {...?hub?.rules.keys, ...kids.keys}.toList()..sort();
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        Text(
          'The tutor runs on this PC (Ollama). It explains and asks back instead of giving answers, '
          'and stays on the topics you set. Children are told you can read what they ask.',
          style: body(13, color: C.muted),
        ),
        const SizedBox(height: 12),
        for (final u in users) ...[
          Panel(
            child: ListTile(
              contentPadding: EdgeInsets.zero,
              title: Text(Hub.display(u), style: body(15, weight: 600)),
              subtitle: Text(_topicsText(kids[u]), style: body(13, color: C.muted)),
              trailing: const Icon(Icons.edit_outlined),
              onTap: () => _edit(u, kids[u] as Map?),
            ),
          ),
          const SizedBox(height: 10),
        ],
        const SizedBox(height: 6),
        Text('Conversations', style: display(18, weight: 700)),
        if (log.isEmpty) Text('Nothing asked yet.', style: body(13, color: C.muted)),
        for (final t in log)
          Padding(
            padding: const EdgeInsets.only(top: 10),
            child: Panel(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    '${Hub.display('${t['user']}')} · ${_when(t['at'] as int? ?? 0)}'
                    '${t['flag'] == 'worry'
                        ? ' · worrying'
                        : t['flag'] == 'off'
                        ? ' · off topic'
                        : ''}',
                    style: body(12, weight: 600, color: t['flag'] == 'worry' ? C.action : C.muted),
                  ),
                  const SizedBox(height: 4),
                  Text('${t['q']}', style: body(14, weight: 600)),
                  const SizedBox(height: 4),
                  Text('${t['a']}', style: body(13, color: C.soft)),
                ],
              ),
            ),
          ),
      ],
    );
  }

  static String _topicsText(Object? k) {
    if (k is! Map) return 'Off · tap to choose topics';
    final topics = (k['topics'] as List? ?? const []).join(', ');
    final level = '${k['level'] ?? ''}';
    return level.isEmpty ? topics : '$topics · $level';
  }

  static String _when(int at) {
    final d = DateTime.fromMillisecondsSinceEpoch(at * 1000);
    String two(int n) => n.toString().padLeft(2, '0');
    return '${two(d.day)}/${two(d.month)} ${two(d.hour)}:${two(d.minute)}';
  }

  Future<void> _edit(String user, Map? cur) async {
    final topics = TextEditingController(text: (cur?['topics'] as List? ?? const []).join('\n'));
    final level = TextEditingController(text: '${cur?['level'] ?? ''}');
    final ok = await showDialog<bool>(
      context: context,
      builder: (c) => AlertDialog(
        title: Text('Tutor for ${Hub.display(user)}'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: topics,
              minLines: 3,
              maxLines: 6,
              decoration: const InputDecoration(labelText: 'Topics, one per line', hintText: 'Fractions\nVolcanoes'),
            ),
            TextField(
              controller: level,
              maxLength: 40,
              decoration: const InputDecoration(labelText: 'Level', hintText: 'Year 4'),
            ),
          ],
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(c).pop(false), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.of(c).pop(true), child: const Text('Save')),
        ],
      ),
    );
    if (ok != true) return;
    _send({
      'topics': {'user': user, 'topics': topics.text.split('\n'), 'level': level.text},
    });
  }
}
