import 'package:material_ui/material_ui.dart';

import '../hub.dart';
import '../main.dart';
import '../modules.dart';

/// Family PC → Modules: turn optional features on or off. Reached only when [modules]
/// isn't empty.
class ModulesScreen extends StatelessWidget {
  const ModulesScreen({super.key, this.list = modules});
  final List<HearthModule> list;

  @override
  Widget build(BuildContext context) {
    final h = hub;
    return Scaffold(
      appBar: AppBar(title: const Text('Modules'), backgroundColor: C.ground),
      body: h == null ? _tiles(null) : ListenableBuilder(listenable: h, builder: (_, _) => _tiles(h)),
    );
  }

  Widget _tiles(Hub? h) => ListView(
    children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
        child: Text(
          'Extra features for the family PC. Each is off until you turn it on.',
          style: body(14, color: C.muted),
        ),
      ),
      for (final m in list)
        SwitchListTile(
          title: Text(m.title),
          subtitle: Text(
            h != null && h.moduleAvailable(m) ? m.description : 'Install ${m.package} on the PC to use this.',
            style: body(13, color: C.muted),
          ),
          value: h != null && h.moduleOn(m),
          onChanged: h != null && h.moduleAvailable(m) ? (on) => h.setModule(m, on) : null,
        ),
    ],
  );
}
