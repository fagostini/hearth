import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../modules.dart';
import 'widgets.dart';

/// The learning module's last state from the PC: {tasks, log, minutes}.
final learningState = ValueNotifier<Map<String, dynamic>?>(null);

void onLearning(Hub hub, int v, Object? payload) {
  if (payload is Map && payload['state'] is Map) {
    learningState.value = Map<String, dynamic>.from(payload['state'] as Map);
  }
}

/// Family PC → Modules → Learning: homework tasks per child (with a reward in minutes), and
/// what they practised or read today.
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
                const SizedBox(height: 8),
                for (final t in tasks.where((t) => t['user'] == u))
                  ListTile(
                    contentPadding: EdgeInsets.zero,
                    leading: Icon(t['done'] == true ? Icons.check_circle : Icons.radio_button_unchecked),
                    title: Text('${t['text']}'),
                    subtitle: (t['minutes'] as int? ?? 0) > 0 ? Text('+${t['minutes']} min when done') : null,
                    trailing: IconButton(
                      icon: const Icon(Icons.delete_outline),
                      tooltip: 'Remove',
                      onPressed: () => _send({'del': t['id']}),
                    ),
                  ),
                for (final e in log.where((e) => e['user'] == u))
                  Text(
                    e['kind'] == 'reading'
                        ? 'Read ${e['minutes']} min${'${e['detail']}'.isEmpty ? '' : ': ${e['detail']}'}'
                        : '${appName('${e['app']}')}: ${e['minutes']} min ${e['kind']}',
                    style: body(13, color: C.muted),
                  ),
                Align(
                  alignment: Alignment.centerLeft,
                  child: TextButton.icon(
                    icon: const Icon(Icons.add),
                    label: const Text('Add homework'),
                    onPressed: () => _add(u),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 12),
        ],
      ],
    );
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
