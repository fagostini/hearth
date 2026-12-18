import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import 'widgets.dart';

/// Family PC → Activity: what each parent did, newest first, so two parents see each
/// other's yes, no, extra time, locks and rule changes. Kept 30 days on the PC.
class ActivityScreen extends StatefulWidget {
  const ActivityScreen({super.key});

  @override
  State<ActivityScreen> createState() => _ActivityScreenState();
}

class _ActivityScreenState extends State<ActivityScreen> {
  @override
  void initState() {
    super.initState();
    hub?.requestAudit().catchError((Object e) => debugPrint('hearth: audit: $e'));
  }

  @override
  Widget build(BuildContext context) {
    final h = hub;
    return Scaffold(
      appBar: AppBar(title: const Text('Activity'), backgroundColor: C.ground),
      body: h == null ? _list(null) : ListenableBuilder(listenable: h, builder: (_, _) => _list(h)),
    );
  }

  Widget _list(Hub? h) {
    final entries = h?.audit ?? const [];
    if (entries.isEmpty) {
      return Center(
        child: Text('Nothing yet.', style: body(14, color: C.muted)),
      );
    }
    return ListView(
      children: [
        for (final e in entries)
          ListTile(
            title: Text(auditText(e)),
            subtitle: Text(_when(DateTime.fromMillisecondsSinceEpoch(e.at * 1000)), style: body(13, color: C.muted)),
          ),
      ],
    );
  }

  static String _when(DateTime t) {
    final now = DateTime.now();
    final hm = '${t.hour.toString().padLeft(2, '0')}:${t.minute.toString().padLeft(2, '0')}';
    if (t.year == now.year && t.month == now.month && t.day == now.day) return 'Today $hm';
    return '${t.day}/${t.month} $hm';
  }
}
